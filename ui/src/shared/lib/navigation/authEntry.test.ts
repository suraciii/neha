import { afterEach, describe, expect, it } from "vitest";
import { returnToFromLocation } from "./authEntry";

afterEach(() => {
  history.replaceState(null, "", "/");
});

describe("returnToFromLocation", () => {
  it("preserves a root-path query and hash for an external OAuth round trip", () => {
    history.replaceState(null, "", "/?chat=g1&thread=t1#m1");
    expect(returnToFromLocation()).toBe("/?chat=g1&thread=t1#m1");
    history.replaceState(null, "", "/?chat=g1&thread=t1&extra=1&next=https://evil.example#m1");
    expect(returnToFromLocation()).toBe("/?chat=g1&thread=t1#m1");
  });

  it("keeps an explicit safe return_to and ignores non-root paths without one", () => {
    history.replaceState(null, "", "/?return_to=%2Fdevice%3Fcode%3DABCD");
    expect(returnToFromLocation()).toBe("/device?code=ABCD");
    history.replaceState(null, "", "/login?oauth_error=cancelled");
    expect(returnToFromLocation()).toBe("");
    history.replaceState(null, "", "/?space=space-1&failed=1");
    expect(returnToFromLocation()).toBe("");
    history.replaceState(null, "", "/");
    expect(returnToFromLocation()).toBe("");
  });
});
