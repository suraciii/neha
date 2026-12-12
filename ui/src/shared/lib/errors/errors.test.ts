import { describe, expect, it } from "vitest";
import { ApiError, ProtocolError } from "@/shared/api";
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

describe("credential field failures", () => {
  it("names a wrong current password instead of a short new one", () => {
    const refusal = new ApiError(
      400,
      "invalid_current_password",
      "the current password is not correct",
    );
    expect(messageFor(refusal)).toBe("The current password is not correct.");
  });

  it("keeps the short-password sentence for its own code", () => {
    const refusal = new ApiError(400, "password_too_short", "a password is at least 8 characters");
    expect(messageFor(refusal)).toBe("The password is too short. Use at least 8 characters.");
  });

  it("leaves an unclassified invalid argument generic", () => {
    expect(messageFor(new ApiError(400, "invalid_argument", "the value is unusable"))).toBe(
      "There is a problem with that value.",
    );
  });

  it("names a Deployment that turned password sign-in off", () => {
    const refusal = new ApiError(403, "password_login_disabled", "password sign-in is off");
    expect(messageFor(refusal)).toBe(
      "This Deployment signs people in with an identity provider, so password sign-in is turned off.",
    );
  });
});
