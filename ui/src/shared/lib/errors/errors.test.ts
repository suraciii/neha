import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import { ProtocolError } from "@/shared/api";
import { ApiError } from "@/shared/http";
import { setLocale } from "@/shared/i18n";
import { invalidArgumentReason, isAccessLost, messageFor, providerWriteError } from "./errors";

afterEach(() => {
  flush(() => setLocale("en-US"));
});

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
  it("names a Deployment domain allowlist refusal by its typed code instead of message text", () => {
    expect(messageFor(new ProtocolError("mcp_domain_not_allowed", "any detail"))).toBe(
      "This Deployment does not allow connecting to that MCP server domain.",
    );
    expect(messageFor(new ApiError(403, "mcp_domain_not_allowed", "any detail"))).toBe(
      "This Deployment does not allow connecting to that MCP server domain.",
    );
    expect(messageFor(new ProtocolError("forbidden", "only the Admin installs a package"))).toBe(
      "This Space does not allow that change.",
    );
  });
});

describe("actionable protocol and API error mapping", () => {
  it.each([
    ["unavailable", "The Space is temporarily unavailable. Please try again."],
    ["conflict", "This item changed before your request finished. Refresh and try again."],
    [
      "idempotency_conflict",
      "This item changed before your request finished. Refresh and try again.",
    ],
    ["rate_limited", "Too many requests right now. Please try again in a moment."],
    ["unsupported_version", "This Space needs an update before completing that request."],
  ])("maps ProtocolError %s to actionable English copy", (code, expected) => {
    expect(messageFor(new ProtocolError(code, "raw detail"))).toBe(expected);
  });

  it("maps ApiError transient, conflict, and version codes while preserving auth rate-limit copy", () => {
    expect(messageFor(new ApiError(503, "unavailable", "down"))).toBe(
      "The Space is temporarily unavailable. Please try again.",
    );
    expect(messageFor(new ApiError(409, "conflict", "stale"))).toBe(
      "This item changed before your request finished. Refresh and try again.",
    );
    expect(messageFor(new ApiError(409, "idempotency_conflict", "dup"))).toBe(
      "This item changed before your request finished. Refresh and try again.",
    );
    expect(messageFor(new ApiError(426, "unsupported_version", "old"))).toBe(
      "This Space needs an update before completing that request.",
    );
    expect(messageFor(new ApiError(429, "rate_limited", "slow down"))).toBe(
      "Too many sign-in attempts. Wait a few minutes.",
    );
  });

  it("localizes protocol errors into Simplified Chinese", () => {
    flush(() => setLocale("zh-CN"));
    expect(messageFor(new ProtocolError("unavailable", "down"))).toBe(
      "服务暂时不可用，请稍后重试。",
    );
    expect(messageFor(new ProtocolError("conflict", "stale"))).toBe(
      "状态刚发生变化，请刷新后重试。",
    );
    expect(messageFor(new ProtocolError("rate_limited", "slow"))).toBe(
      "请求过于频繁，请稍后再试。",
    );
    expect(messageFor(new ProtocolError("unsupported_version", "old"))).toBe(
      "当前 Space 需要更新后才能完成此操作。",
    );
  });

  it("maps an HTTP TimeoutError to the unreachable copy", () => {
    expect(messageFor(new DOMException("The request timed out.", "TimeoutError"))).toBe(
      "Can’t connect right now. Check your connection and try again.",
    );
  });

  it("ignores Object.prototype keys in untrusted error codes", () => {
    for (const code of ["toString", "constructor", "valueOf", "__proto__"]) {
      expect(messageFor(new ProtocolError(code, "raw"))).toBe(
        "The Space cannot complete this request.",
      );
      expect(messageFor(new ApiError(500, code, "raw"))).toBe(
        "The Space cannot complete this request.",
      );
    }
  });
});

describe("isAccessLost", () => {
  it("detects forbidden/not_found wire codes and 403/404 HTTP statuses", () => {
    expect(isAccessLost(new ProtocolError("forbidden", "no"))).toBe(true);
    expect(isAccessLost(new ProtocolError("not_found", "gone"))).toBe(true);
    expect(isAccessLost(new ApiError(403, "forbidden", "no"))).toBe(true);
    expect(isAccessLost(new ApiError(404, "not_found", "gone"))).toBe(true);
    expect(isAccessLost(new ApiError(403, "http_error", "no"))).toBe(true);
    expect(isAccessLost({ status: 404 })).toBe(true);
    expect(isAccessLost({ code: "forbidden" })).toBe(true);
  });

  it("returns false for transient, internal, and non-object failures", () => {
    expect(isAccessLost(new ProtocolError("unavailable", "down"))).toBe(false);
    expect(isAccessLost(new ProtocolError("timeout", "slow"))).toBe(false);
    expect(isAccessLost(new ApiError(500, "internal", "boom"))).toBe(false);
    expect(isAccessLost(new ApiError(401, "unauthorized", "signed out"))).toBe(false);
    expect(isAccessLost(new Error("forbidden"))).toBe(false);
    expect(isAccessLost("forbidden")).toBe(false);
    expect(isAccessLost(null)).toBe(false);
    expect(isAccessLost(undefined)).toBe(false);
  });
});
