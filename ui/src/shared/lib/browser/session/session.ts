import { ProtocolError } from "@/shared/lib/errors";

export { CURSOR_KEY, clearCursor, isCursor, MAX_CURSOR, readCursor, saveCursor } from "./cursor";

// What a lost session looks like on the command surface.

// Whether a failure says the Space no longer accepts this client's session.
export function refusedSession(reason: unknown): boolean {
  return reason instanceof ProtocolError && reason.code === "unauthorized";
}
