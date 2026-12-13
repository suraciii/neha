// Whether this client may take control of a Bot's Computer screen. The Chat's
// Screen viewport, its header, its stream, and a Board Task Thread all offer or
// withhold the same claim, so one rule decides it from the Computer, the Bot,
// the viewer, and the machine this browser is paired with.
import type { Bot, Computer } from "@/shared/api";
import { computerOffersScreen } from "@/shared/api";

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
