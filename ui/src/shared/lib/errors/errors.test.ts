import { describe, expect, it } from "vitest";
import { ProtocolError } from "@/shared/api";
import { messageFor, providerWriteError } from "./errors";

describe("provider write errors", () => {
  it("keeps the Space's invalid-argument sentence", () => {
    const refusal = new ProtocolError("invalid_argument", "the default Model cannot be paused");
    expect(messageFor(providerWriteError(refusal))).toBe("the default Model cannot be paused");
  });

  it("keeps a retryable Space-side failure sentence", () => {
    const refusal = new ProtocolError(
      "unavailable",
      "the Deployment's hosted Models could not be read; try again",
    );
    expect(messageFor(providerWriteError(refusal))).toBe(
      "the Deployment's hosted Models could not be read; try again",
    );
  });

  it("keeps the generic invalid notice when the Space gives no sentence", () => {
    const refusal = new ProtocolError("invalid_argument", "");
    expect(messageFor(providerWriteError(refusal))).toBe(
      "The connection did not complete. Check the address, protocol, and key, then try again.",
    );
  });
});
