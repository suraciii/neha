import { afterEach, describe, expect, it } from "vitest";
import { ApiError } from "@/shared/http";

import { setLocale } from "@/shared/i18n";
import { entryError, formatDeviceCode, normalizeDeviceCode } from "./model";

afterEach(() => setLocale("en-US"));

describe("entry failures", () => {
  it("names the deployment's own sign-in identifier", () => {
    const refused = new ApiError(401, "unauthorized", "the email or password is not correct");
    expect(entryError(refused, "login", true)).toBe("Incorrect email or password.");
    expect(entryError(refused, "login", false)).toBe("Incorrect username or password.");
  });

  it("names the credential field that failed instead of the generic value error", () => {
    expect(entryError(new ApiError(400, "password_too_short", "x"), "register", true)).toBe(
      "The password is too short. Use at least 8 characters.",
    );
    expect(entryError(new ApiError(400, "invalid_email", "x"), "reset", true)).toBe(
      "Enter an email address, such as you@example.com.",
    );
    expect(entryError(new ApiError(400, "invalid_username", "x"), "register", false)).toBe(
      "Use a username of 1 to 64 printable characters, with no spaces at the ends.",
    );
    expect(entryError(new ApiError(400, "invalid_display_name", "x"), "register", true)).toBe(
      "Use a display name of 1 to 64 characters.",
    );
  });

  it("names a Deployment that turned password sign-in off", () => {
    const refused = new ApiError(403, "password_login_disabled", "password sign-in is off");
    expect(entryError(refused, "login", true)).toBe(
      "This Deployment signs people in with an identity provider, so password sign-in is turned off.",
    );
  });
});

describe("device codes", () => {
  it("shows either spelling the same way", () => {
    expect(formatDeviceCode("ABCD2345")).toBe("ABCD-2345");
    expect(formatDeviceCode("abcd-2345")).toBe("ABCD-2345");
    expect(formatDeviceCode("ABCD-2345")).toBe("ABCD-2345");
    expect(normalizeDeviceCode(" abcd-2345 ")).toBe("ABCD-2345");
  });

  it("groups only a complete eight-character code", () => {
    expect(formatDeviceCode("WXYZ")).toBe("WXYZ");
    expect(formatDeviceCode("")).toBe("");
  });
});
