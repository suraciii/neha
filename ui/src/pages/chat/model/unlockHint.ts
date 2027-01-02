// The quiet "unlocked, continue" bar above a single Chat's composer.
//
// It appears only for the last Bot reply of the open Chat, only while that
// reply is younger than fifteen minutes, and only when the Computer its Run
// was refused on now reports an active desktop session. The bar never sends
// anything by itself: the User's click is the one action it offers.
import type { Computer, Message } from "@/shared/api";
import { hasActiveDesktopSession } from "@/shared/i18n";
import { computerDisplayName } from "@/shared/lib/computers";

/** How long a refused Bot reply may offer the one-click continue. */
export const UNLOCK_HINT_WINDOW_MS = 15 * 60 * 1000;

export interface UnlockHint {
  /** The Computer's display name for this reader. */
  computer: string;
  computerId: string;
  /** The Run whose reply was refused while that Computer was locked. */
  run: string;
}

export interface UnlockHintInput {
  messages: readonly Message[];
  computers: readonly Computer[] | undefined;
  /** Refused Run -> the Computer whose locked desktop refused it. */
  refusals: Readonly<Record<string, string>> | undefined;
  now: number;
}

/**
 * The one unlock hint the open Chat may show right now, or null.
 */
export function unlockHintFor(input: UnlockHintInput): UnlockHint | null {
  const last = input.messages.at(-1);
  if (!last || last.author.kind !== "bot" || !last.run) return null;
  const computerId = input.refusals?.[last.run];
  if (!computerId) return null;
  const at = Date.parse(last.at);
  if (!Number.isFinite(at) || input.now - at >= UNLOCK_HINT_WINDOW_MS) return null;
  const computers = input.computers ?? [];
  const computer = computers.find((entry) => entry.id === computerId);
  if (!computer || computer.online !== true) return null;
  if (!hasActiveDesktopSession(computer.permissions)) return null;
  return {
    computer: computerDisplayName(computer, computers),
    computerId,
    run: last.run,
  };
}
