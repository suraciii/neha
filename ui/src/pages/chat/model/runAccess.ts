import type { Message } from "@/shared/api";

// The Run details reader belongs to the User the Run acts for. A Group lists
// another member's active Run, so the page needs positive evidence that this
// User's own Message started it (or the Space marked the Bot reply readable).
export function messageReadsRun(message: Message, account: string, run: string): boolean {
  if (message.run_summary?.run === run) return true;
  return (
    message.author.kind === "user" &&
    message.author.id === account &&
    (message.run === run || (message.runs ?? []).includes(run))
  );
}

export function canReadRun(messages: Message[], account: string, run: string): boolean {
  return messages.some((message) => messageReadsRun(message, account, run));
}
