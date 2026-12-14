import { afterEach, describe, expect, it } from "vitest";

import {
  consoleHref,
  isConsolePath,
  isLegacyConsolePath,
  readConsoleAddress,
} from "./consoleRoute";

function at(path: string, search = "", hash = "") {
  window.history.replaceState(null, "", `${path}${search}${hash}`);
}

describe("consoleRoute", () => {
  afterEach(() => at("/"));

  it("reads the Console's own sections", () => {
    at("/console/spaces");
    expect(readConsoleAddress()).toEqual({ section: "spaces", adminTab: null, canonical: null });

    at("/console/invitations");
    expect(readConsoleAddress()).toEqual({
      section: "invitations",
      adminTab: null,
      canonical: null,
    });

    at("/console/account");
    expect(readConsoleAddress()).toEqual({ section: "account", adminTab: null, canonical: null });

    at("/console/admin/credits");
    expect(readConsoleAddress()).toEqual({
      section: "admin",
      adminTab: "credits",
      canonical: null,
    });

    at("/console/admin/unknown");
    expect(readConsoleAddress()).toEqual({ section: "admin", adminTab: null, canonical: null });
  });

  it("leaves an unknown section for the default-section answer", () => {
    at("/console/unknown");
    expect(readConsoleAddress().section).toBeNull();
    expect(readConsoleAddress().canonical).toBeNull();
  });

  it("keeps the query and fragment when an earlier address moves", () => {
    at("/account", "?oauth_pending=wait-1", "#done");
    expect(readConsoleAddress()).toEqual({
      section: "account",
      adminTab: null,
      canonical: "/console/account?oauth_pending=wait-1#done",
    });

    at("/your-spaces");
    expect(readConsoleAddress().canonical).toBe("/console/spaces");

    at("/admin/accounts");
    expect(readConsoleAddress()).toEqual({
      section: "admin",
      adminTab: "accounts",
      canonical: "/console/admin/accounts",
    });
  });

  it("recognizes the Console and earlier Console addresses only at segment boundaries", () => {
    for (const path of [
      "/console",
      "/console/",
      "/console/spaces",
      "/console/admin/models",
      "/console.html",
      "/host.html",
    ]) {
      expect(isConsolePath(path), path).toBe(true);
    }
    for (const path of ["/consoles", "/console-other", "/", "/settings"]) {
      expect(isConsolePath(path), path).toBe(false);
    }
    for (const path of ["/admin", "/admin/accounts", "/account", "/your-spaces"]) {
      expect(isLegacyConsolePath(path), path).toBe(true);
    }
    for (const path of ["/administrator", "/account-extra", "/your-spaces/one"]) {
      expect(isLegacyConsolePath(path), path).toBe(false);
    }
  });

  it("names one address per section", () => {
    expect(consoleHref("spaces")).toBe("/console/spaces");
    expect(consoleHref("admin")).toBe("/console/admin");
    expect(consoleHref("admin", "system")).toBe("/console/admin/system");
  });
});
