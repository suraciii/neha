import { describe, expect, it } from "vitest";
import { ApiError } from "@/shared/http";
import { connectRateLimited, connectRequestGone } from "./connect";

describe("browser connect error classifiers", () => {
  it("recognizes 404, 410, and the real HostErrorCode gone", () => {
    expect(connectRequestGone(new ApiError(404, "not_found", "not found"))).toBe(true);
    expect(connectRequestGone(new ApiError(410, "gone", "expired"))).toBe(true);
    expect(connectRequestGone(new ApiError(409, "gone", "gone"))).toBe(true);
    expect(connectRequestGone(new ApiError(500, "expired", "stale"))).toBe(false);
    expect(connectRequestGone(new ApiError(500, "internal", "boom"))).toBe(false);
    expect(connectRequestGone(new Error("gone"))).toBe(false);
  });

  it("recognizes 429 and rate_limited", () => {
    expect(connectRateLimited(new ApiError(429, "rate_limited", "slow down"))).toBe(true);
    expect(connectRateLimited(new ApiError(429, "http_error", "slow down"))).toBe(true);
    expect(connectRateLimited(new ApiError(400, "rate_limited", "slow down"))).toBe(true);
    expect(connectRateLimited(new ApiError(500, "internal", "boom"))).toBe(false);
  });
});
