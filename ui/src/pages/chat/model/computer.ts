// What a Computer is called in the reader's language. The Chat header, the
// Chat's Computer panel, the Bot's details panel and the roster's Computer chip
// name the same Computer, so one rule names its kind, its sharing and its
// label wherever it appears.

import { type Bot, type Computer, type ComputerSharing, computerOffersScreen } from "@/shared/api";
import { t } from "@/shared/i18n";
import { escapeControls } from "@/shared/lib/format";

// Its kind: a Local Computer the User controls, a Hosted Computer the Space
// provides, or an SSH Computer the Space reaches at an account on a host.
export function computerKind(computer: Computer): string {
  if (computer.kind === "ssh") return t("chat.sshComputer");
  return computer.kind === "local" ? t("chat.localComputer") : t("chat.hostedComputer");
}

// The account, host, and port the Space signs in to an SSH Computer with. The
// settings are the owner's alone: a reader who is not the owner is told only
// about the Computer's state.
function sshEndpoint(computer: Computer): string | null {
  if (computer.kind !== "ssh" || computer.ssh === null || computer.ssh === undefined) return null;
  return `${computer.ssh.username}@${computer.ssh.host}:${computer.ssh.port}`;
}

// How an SSH Computer's last connection ended in this Space process: Ready
// before its first connection and after an idle one closes, Connected while
// one is open, and Unreachable after an attempt fails. Null for every other
// kind; an SSH Computer on a Space that reports no state keeps the channel's
// online word.
export function sshState(computer: Computer | null | undefined): string | null {
  if (computer?.kind !== "ssh") return null;
  const status = computer.ssh_status;
  if (status === "ready") return t("computer.state.sshReady");
  if (status === "connected") return t("computer.state.sshConnected");
  if (status !== undefined && status !== null) return t("computer.state.sshUnreachable");
  return computer.online ? t("chat.online") : t("chat.offline");
}

// The same state word with the Space's reason, so a failed attempt says why.
// Only the Computer's owner reads the real reason; every other reader is told
// that the host could not be reached.
export function sshStateWithReason(computer: Computer | null | undefined): string | null {
  if (computer?.kind !== "ssh") return null;
  const status = computer.ssh_status;
  if (status === undefined || status === null || typeof status === "string") {
    return sshState(computer);
  }
  const reason = escapeControls(status.unreachable.trim());
  return reason === ""
    ? t("computer.state.sshUnreachable")
    : t("computer.state.sshUnreachableWithReason", { reason });
}

// Who may use it: any of its owner's Bots, or one Bot alone.
export function computerSharing(sharing: ComputerSharing): string {
  return sharing === "exclusive" ? t("computer.sharing.exclusive") : t("computer.sharing.shared");
}

// A machine the User holds rather than one the Space provides: the Local
// Computer they paired and the SSH Computer they hold an account on. A Bot may
// live on either, and a Computer Grant may name either. A Hosted Computer
// belongs to the Space: the User names it neither as a new Bot's Home nor as a
// Computer Grant target.
export function computerIsOwnMachine(computer: Computer | null | undefined): boolean {
  return computer?.kind === "local" || computer?.kind === "ssh";
}

// A Computer's workspace is a path on a Computer the User paired, and a paired
// record does not always name one: the identifier the Space gave it is what
// tells one Computer from another. It is the whole identifier, because the
// leading part of a time-ordered one is the time it was made, and two Computers
// paired within the same window begin it alike. A workspace it does name, and
// whether it is online, come after the identifier. An SSH Computer names the
// account and host the Space signs in to instead of its identifier, for its
// owner alone, and says Ready or Connected or Unreachable rather than Online or
// Offline.
export function computerLabel(known: Computer): string {
  const kind = computerKind(known);
  const endpoint = sshEndpoint(known);
  const named = known.workspace.trim();
  const parts = [endpoint === null ? `${kind} ${known.id}` : `${kind} ${endpoint}`];
  if (named !== "") parts.push(named);
  const state = sshState(known);
  if (state !== null) parts.push(state);
  else if (!known.online) parts.push(t("chat.offline"));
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
