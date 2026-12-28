// A refused or lost command on the client's wire. The transport raises it and
// every surface reports it through the same error vocabulary.
export class ProtocolError extends Error {
  readonly code: string;
  /**
   * Whether the command's outcome is known. A command that never left the
   * client or that the Space answered with an error is certain; one the client
   * sent and never heard back about may have been recorded all the same.
   */
  readonly certain: boolean;
  /** The Space's client release when its rejection named one. */
  readonly release: string | null;

  constructor(code: string, message: string, certain = true, release: string | null = null) {
    super(message);
    this.name = "ProtocolError";
    this.code = code;
    this.certain = certain;
    this.release = release;
  }
}
