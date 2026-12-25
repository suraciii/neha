import { afterEach, describe, expect, it } from "vitest";

import {
  consoleHref,
  isConsolePath,
  isLegacyConsolePath,
  pushConsoleHistory,
  readConsoleAddress,
  replaceConsoleHistory,
  seedConsoleHistory,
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

    at("/console/billing");
    expect(readConsoleAddress()).toEqual({ section: "billing", adminTab: null, canonical: null });

    at("/console/admin/credits");
    expect(readConsoleAddress()).toEqual({
      section: "admin",
      adminTab: "credits",
      canonical: null,
    });

    at("/console/admin/plugins");
    expect(readConsoleAddress()).toEqual({
      section: "admin",
      adminTab: "plugins",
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
    expect(consoleHref("billing")).toBe("/console/billing");
    expect(consoleHref("admin")).toBe("/console/admin");
    expect(consoleHref("admin", "system")).toBe("/console/admin/system");
  });
});

describe("console history state", () => {
  afterEach(() => at("/"));

  it("seeds the first Console entry with step 0 and keeps its address", () => {
    window.history.replaceState(null, "", "/console/spaces?tab=1#top");
    seedConsoleHistory();

    expect(window.history.state).toMatchObject({
      surface: "console",
      step: 0,
      entry: expect.any(Boolean),
    });
    expect(window.location.pathname).toBe("/console/spaces");
    expect(window.location.search).toBe("?tab=1");
    expect(window.location.hash).toBe("#top");
  });

  it("keeps a state an earlier Console entry already recorded", () => {
    window.history.replaceState(
      { surface: "console", step: 2, entry: false },
      "",
      "/console/account",
    );
    seedConsoleHistory();
    expect(window.history.state).toEqual({ surface: "console", step: 2, entry: false });
  });

  it("pushes monotonically and replaces without moving the step", () => {
    at("/console/spaces");
    seedConsoleHistory();
    const entry = window.history.state.entry;

    pushConsoleHistory("/console/admin");
    expect(window.history.state).toEqual({ surface: "console", step: 1, entry });

    replaceConsoleHistory("/console/admin/accounts");
    expect(window.history.state).toEqual({ surface: "console", step: 1, entry });

    pushConsoleHistory("/console/account");
    expect(window.history.state).toEqual({ surface: "console", step: 2, entry });
  });

  it("starts a new step when the current state is not the Console's", () => {
    window.history.replaceState({ chat: "c1" }, "", "/console/spaces");
    replaceConsoleHistory("/console/account");
    expect(window.history.state).toMatchObject({ surface: "console", step: 0 });

    window.history.replaceState({ chat: "c1" }, "", "/console/spaces");
    pushConsoleHistory("/console/admin");
    expect(window.history.state).toMatchObject({ surface: "console", step: 1 });
  });
});
