// Whether this client may take control of a Bot's Computer screen. The Chat's
// Screen viewport, its header, its stream, and a Board Task Thread all offer or
// withhold the same claim, so one rule decides it from the Computer, the Bot,
// the viewer, and the machine this browser is paired with.
import { type Bot, type Computer, computerOffersScreen } from "@/shared/api/wire";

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

// Whether a Local Computer takeover wait should present the direct "I've
// handled it, continue" card instead of remote screen takeover: true when the
// daemon has no remote screen control, or when the viewer is already sitting at
// the same Local Computer (where remote viewing/control is intentionally off).
export function localComputerNeedsDirectAssistance(
  computer: Computer | null | undefined,
  bot: Bot | null | undefined,
  accountId: string,
  localComputerId: string | null | undefined,
  isLocalSpacePage = false,
  accepted = false,
): boolean {
  if (computer?.kind !== "local") return false;
  if (computerCanControl(computer, bot, accountId, localComputerId)) return false;
  if (computer.owner !== accountId || bot?.owner !== accountId) return false;
  if (computer.supports_local_control !== true) return true;
  if (accepted) return false;
  return (
    (localComputerId != null && localComputerId === computer.id) ||
    (isLocalSpacePage && computer.space === true)
  );
}
