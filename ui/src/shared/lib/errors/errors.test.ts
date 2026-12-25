import { describe, expect, it } from "vitest";
import { ApiError, ProtocolError } from "@/shared/api";
import { invalidArgumentReason, messageFor, providerWriteError } from "./errors";

describe("invalid argument reasons", () => {
  it("keeps the Space's own sentence for a refused value", () => {
    expect(
      invalidArgumentReason(
        new ProtocolError("invalid_argument", "a working directory must be an absolute path"),
      ),
    ).toBe("a working directory must be an absolute path");
    expect(invalidArgumentReason(new ApiError(400, "invalid_argument", "a Bot needs a name"))).toBe(
      "a Bot needs a name",
    );
  });

  it("leaves other failures and empty sentences to the caller's fallback", () => {
    expect(invalidArgumentReason(new ProtocolError("forbidden", "no"))).toBeNull();
    expect(invalidArgumentReason(new ProtocolError("invalid_argument", "   "))).toBeNull();
    expect(invalidArgumentReason(new Error("refused"))).toBeNull();
    expect(invalidArgumentReason(null)).toBeNull();
  });
});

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

describe("invitation refusals", () => {
  it.each([
    ["already_member", "This Account is already a Member of this Space."],
    ["invitation_already_pending", "This Account already has a pending invitation to this Space."],
    ["invitation_not_pending", "This invitation is no longer available. Ask for a new one."],
    [
      "membership_cleanup_pending",
      "The previous membership is still being removed. Try again in a moment.",
    ],
    [
      "name_taken",
      "That display name is already used in this Space. Choose another and try again.",
    ],
    [
      "email_unverified",
      "Verify your email address in Account & security before using invitations.",
    ],
    [
      "direct_invitations_unavailable",
      "This Deployment does not offer direct invitations. Share an invitation link instead.",
    ],
    [
      "invitation_limit_reached",
      "This Space has reached its limit of pending direct invitations. Revoke one or wait for it to expire.",
    ],
  ])("names the %s refusal instead of the generic failure", (code, message) => {
    expect(messageFor(new ApiError(409, code, "the Space refused it"))).toBe(message);
  });

  it("maps a Console-style structured error by code and keeps an unknown server sentence", () => {
    class HostError extends Error {
      constructor(
        message: string,
        readonly status: number,
        readonly code: string,
      ) {
        super(message);
        this.name = "HostError";
      }
    }
    expect(messageFor(new HostError("conflict", 409, "already_member"))).toBe(
      "This Account is already a Member of this Space.",
    );
    expect(
      messageFor(new HostError("the email code is not valid", 400, "invalid_email_code")),
    ).toBe("The verification code is not correct or has expired.");
    expect(messageFor(new HostError("the invitation list is not available", 400, "refused"))).toBe(
      "the invitation list is not available",
    );
  });
});

describe("MCP domain allowlist refusals", () => {
  it("names a Deployment domain allowlist refusal instead of generic permission copy", () => {
    const reason = "this Deployment does not allow connecting to that MCP server domain";
    expect(messageFor(new ProtocolError("forbidden", reason))).toBe(
      "This Deployment does not allow connecting to that MCP server domain.",
    );
    expect(messageFor(new ApiError(403, "forbidden", reason))).toBe(
      "This Deployment does not allow connecting to that MCP server domain.",
    );
    expect(messageFor(new ProtocolError("forbidden", "only the Admin installs a package"))).toBe(
      "This Space does not allow that change.",
    );
  });
});
