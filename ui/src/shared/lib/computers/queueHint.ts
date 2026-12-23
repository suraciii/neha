// What a queued Hosted Computer offers the reader, and which Local Computer
// the hint may name. One rule here keeps the Chat's activity rows and the
// Board's Task thread saying the same thing.
import { createEffect, createSignal } from "solid-js";
import type { Computer } from "@/shared/api";
import { isCurrentComputer } from "./computerIdentity";
import { computerUpdateBlocksConnection } from "./updateState";

// How long a queued wake keeps the ordinary waking phrase before the row says
// it is waiting in the queue. It absorbs a hot-idle slot freed in that window
// so the line never flickers between states.
export const QUEUE_SETTLE_MS = 5000;

// The quiet line under a queued or queue-exhausted Run: only a live wake may
// tell the reader they can leave, and a failed Run offers only a next step.
export type QueueHintKind = "useLocal" | "addLocal" | "leave";

export interface QueueHintContext {
  // The Run is still working and waiting in the queue.
  live: boolean;
  // The queued target has kept its state past QUEUE_SETTLE_MS.
  settled: boolean;
  // The reader owns the Bot, so they may change its Computer.
  botOwner: boolean;
  // The failed Run's reason is the fixed queue-exhausted sentence.
  queueExhausted: boolean;
  // The reader's own online Local Computer, when one is usable.
  local: Computer | null;
  narrow: boolean;
  // The callbacks the surface can offer; without one its step is not shown.
  canOpenBotComputer: boolean;
  canOpenComputers: boolean;
}

// Which next step the hint offers, or null for no hint at all. A live wake
// still lets the reader leave; a failed Run never repeats that promise.
export function queueHintKind(ctx: QueueHintContext): QueueHintKind | null {
  if (ctx.live) {
    if (!ctx.settled) return null;
    if (!ctx.botOwner) return "leave";
  } else if (!ctx.queueExhausted || !ctx.botOwner) {
    return null;
  }
  if (ctx.local !== null) {
    if (ctx.canOpenBotComputer) return "useLocal";
    return ctx.live ? "leave" : null;
  }
  if (ctx.narrow) return ctx.live ? "leave" : null;
  if (ctx.canOpenComputers) return "addLocal";
  return ctx.live ? "leave" : null;
}

// The reader's own Local Computer that can take a Bot right now: Local, online,
// owned by them, paired, and not blocked on a required update. The list is the
// one the page shows, so the hint names the same machine as every other surface.
export function onlineLocalComputer(
  computers: readonly Computer[] | undefined,
  viewer: string | undefined,
): Computer | null {
  if (viewer === undefined || computers === undefined) return null;
  return (
    computers.find(
      (computer) =>
        computer.kind === "local" &&
        computer.online === true &&
        computer.owner === viewer &&
        isCurrentComputer(computer) &&
        !computerUpdateBlocksConnection(computer.update_status),
    ) ?? null
  );
}

// Keeps a queued target's ordinary waking phrase for QUEUE_SETTLE_MS. A target
// change, leaving the queue, or the Run ending clears the wait, and disposal
// cancels the timer.
export function createQueueSettle(
  target: () => string | null,
  delay = QUEUE_SETTLE_MS,
): () => boolean {
  const [settled, setSettled] = createSignal<string | null>(null);
  createEffect(target, (key) => {
    setSettled(null);
    if (key === null) return;
    const timer = setTimeout(() => setSettled(key), delay);
    return () => clearTimeout(timer);
  });
  return () => {
    const key = target();
    return key !== null && settled() === key;
  };
}
