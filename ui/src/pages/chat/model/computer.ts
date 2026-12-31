// What a Computer is called in the reader's language. The Chat header, the
// Chat's Computer panel, the Bot's details panel and the roster's Computer chip
// name the same Computer, so one rule names its kind, its sharing and its
// label wherever it appears.

import {
  type ChatStatus,
  type Computer,
  type ComputerCapability,
  type ComputerSharing,
  computerComputeSupported,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  computerCanControl,
  computerDisplayName,
  computerKind,
  isCurrentComputer,
  localComputerCanControl,
  localComputerCanWatch,
  localComputerNeedsDirectAssistance,
  sshStatusText,
} from "@/shared/lib/computers";
import { isComputerTool } from "@/shared/lib/tools";

export {
  computerCanControl,
  computerKind,
  isComputerTool,
  localComputerCanControl,
  localComputerCanWatch,
  localComputerNeedsDirectAssistance,
};

// The account, host, and port the Space signs in to an SSH Computer with. The
// settings are the owner's alone: a reader who is not the owner is told only
// about the Computer's state.
export function sshEndpoint(computer: Computer | null | undefined): string | null {
  if (computer?.kind !== "ssh" || computer.ssh === null || computer.ssh === undefined) return null;
  return `${computer.ssh.username}@${computer.ssh.host}:${computer.ssh.port}`;
}

// Whether the Space may only read from this SSH Computer. Null for any other
// kind, so a caller can keep the two labels apart.
export function sshReadOnly(computer: Computer | null | undefined): string | null {
  if (computer?.kind !== "ssh" || computer.ssh == null) return null;
  return t(
    computer.ssh.read_only ? "settings.computers.ssh.readOnly" : "settings.computers.ssh.readWrite",
  );
}

// How an SSH Computer's last connection ended in this Space process: Ready
// before its first connection and after an idle one closes, Connected while
// one is open, and Unreachable after an attempt fails. Null for every other
// kind; an SSH Computer on a Space that reports no state keeps the channel's
// online word.
export function sshState(computer: Computer | null | undefined): string | null {
  if (computer?.kind !== "ssh") return null;
  return sshStatusText(computer.ssh_status);
}

// The same state word with the Space's reason, so a failed attempt says why.
// Only the Computer's owner reads the real reason; every other reader is told
// that the host could not be reached.
export function sshStateWithReason(computer: Computer | null | undefined): string | null {
  return sshState(computer);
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

// The blank form, file import and Chat card all offer the same alternatives
// to the default Home. A disconnected machine stays visible but unavailable.
export function newBotComputers(computers: readonly Computer[]): Computer[] {
  return computers.filter(
    (known) => !known.space && computerIsOwnMachine(known) && isCurrentComputer(known),
  );
}

export function newBotComputerAvailable(machines: readonly Computer[], selected: string): boolean {
  return selected === "" || machines.some((known) => known.id === selected && known.online);
}

// The new Bot picker adds the SSH endpoint and access to the same name used
// in Settings. Local workspace paths belong in details, not the selector.
export function computerLabel(known: Computer, computers: readonly Computer[] = []): string {
  const kind = computerKind(known);
  const endpoint = sshEndpoint(known);
  const named = known.working_dir.trim();
  const name = computerDisplayName(known, computers);
  const parts = known.kind === "local" ? [name, kind] : [`${kind} ${name}`];
  if (endpoint !== null) parts.push(endpoint);
  const access = sshReadOnly(known);
  if (access !== null) parts.push(access);
  if (endpoint !== null && named !== "") parts.push(named);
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

// Whether the owner may stop this Hosted Computer from the Chat, which is
// also the Screen's restart path. The Chat must be idle; the Screen passes
// `allowWaiting` because a Run waiting for the User to take control holds no
// execution demand and the Space accepts the stop while it waits.
export function canStopHostedComputer(
  computer: Computer | null | undefined,
  accountId: string | null | undefined,
  capability: ComputerCapability | null | undefined,
  options: { status: ChatStatus; allowWaiting?: boolean },
): boolean {
  if (computer?.kind !== "hosted") return false;
  if (computer.owner !== accountId) return false;
  const settled =
    options.status === "idle" || (options.allowWaiting === true && options.status === "waiting");
  if (!settled) return false;
  if (capability === null || capability === undefined) return false;
  if (!computerComputeSupported(capability)) return false;
  if (capability.always_on === true) return false;
  return (
    computer.restoring === true ||
    (computer.asleep !== true && (computer.online === true || computer.starting === true))
  );
}
