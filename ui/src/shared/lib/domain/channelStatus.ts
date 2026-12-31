import type { ChannelSummary } from "@/shared/api";

/**
 * Returns the trimmed error message on a channel connection when one is
 * recorded, or `null` when absent or whitespace-only.
 */
export function activeChannelError(connection: Pick<ChannelSummary, "last_error">): string | null {
  if (typeof connection.last_error !== "string") return null;
  const trimmed = connection.last_error.trim();
  return trimmed.length > 0 ? trimmed : null;
}

/**
 * Returns the user-facing status of a channel connection.
 *
 * An `active` connection that carries a non-empty `last_error` (for example
 * sustained upstream poll failures) is surfaced as `paused` ("Temporarily
 * interrupted") rather than falsely claiming "Connected".
 */
export function effectiveChannelStatus(
  connection: Pick<ChannelSummary, "status" | "last_error">,
): ChannelSummary["status"] {
  if (connection.status === "active" && activeChannelError(connection) !== null) {
    return "paused";
  }
  return connection.status;
}
