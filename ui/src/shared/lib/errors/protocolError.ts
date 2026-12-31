import type { ErrorCode } from "@/generated/error";

/** Transport-level errors synthesized locally by the WebSocket client. */
export type TransportErrorCode = "closed" | "network" | "timeout" | "hello_timeout" | "protocol";

/**
 * Stable Space command-surface error codes, local transport codes, and an open
 * string fallback so unknown future server codes decode without crashing.
 */
export type ProtocolErrorCode = ErrorCode | TransportErrorCode | (string & {});

// A refused or lost command on the client's wire. The transport raises it and
// every surface reports it through the same error vocabulary.
export class ProtocolError extends Error {
  readonly code: ProtocolErrorCode;
  /**
   * Whether the command's outcome is known. A command that never left the
   * client or that the Space answered with an error is certain; one the client
   * sent and never heard back about may have been recorded all the same.
   */
  readonly certain: boolean;
  /** The Space's client release when its rejection named one. */
  readonly release: string | null;

  constructor(
    code: ProtocolErrorCode,
    message: string,
    certain = true,
    release: string | null = null,
  ) {
    super(message);
    this.name = "ProtocolError";
    this.code = code;
    this.certain = certain;
    this.release = release;
  }
}
