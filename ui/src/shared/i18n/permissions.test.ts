import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";

import { setLocale } from "./i18n";
import {
  hasActiveDesktopSession,
  hasLockedDesktopSession,
  permissionKind,
  permissionState,
} from "./permissions";

afterEach(() => {
  flush(() => setLocale("en-US"));
});

describe("permission presentation", () => {
  it("maps desktop session states without requiring the Windows hint", () => {
    expect(permissionKind("desktop_session")).toBe("Desktop session");
    expect(permissionKind("accessibility", true)).toBe("Desktop session");
    expect(permissionKind("accessibility")).toBe("Accessibility");
    expect(permissionState("locked")).toBe("Locked");
    expect(permissionState("unlocked")).toBe("Active");
    expect(permissionState("denied", true)).toBe("Locked");
    expect(permissionState("granted", true)).toBe("Active");
    expect(permissionState("unfamiliar")).toBe("Unknown");
  });

  it("recognizes locked and active desktop sessions", () => {
    expect(hasLockedDesktopSession([{ kind: "desktop_session", state: "locked" }])).toBe(true);
    expect(hasLockedDesktopSession([{ kind: "desktop_session", state: "denied" }])).toBe(true);
    expect(hasLockedDesktopSession([{ kind: "desktop_session", state: "unlocked" }])).toBe(false);
    expect(hasActiveDesktopSession([{ kind: "desktop_session", state: "unlocked" }])).toBe(true);
    expect(hasActiveDesktopSession([{ kind: "accessibility", state: "granted" }])).toBe(true);
    expect(hasActiveDesktopSession([{ kind: "desktop_session", state: "locked" }])).toBe(false);
  });
});
