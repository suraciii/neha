import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  consumeReturnSpace,
  rememberReturnSpace,
  returnSpaceForAccount,
  returnSpaceFromLocation,
} from "./hostLocation";

function visit(path: string) {
  window.history.replaceState(null, "", path);
}

function setReferrer(value: string) {
  Object.defineProperty(document, "referrer", { configurable: true, value });
}

beforeEach(() => {
  visit("/");
  window.sessionStorage.clear();
  setReferrer("");
});

afterEach(() => {
  visit("/");
  window.sessionStorage.clear();
  Reflect.deleteProperty(document, "referrer");
});

describe("returnSpaceFromLocation", () => {
  it("accepts only a Space-address slug from the query", () => {
    visit("/console/account?from=work-2");
    expect(returnSpaceFromLocation()).toBe("work-2");

    for (const unsafe of ["..%2Fevil", "Work", "a.b", "", "-bad", "a_b", "work%2Fother"]) {
      visit(`/console/account?from=${unsafe}`);
      expect(returnSpaceFromLocation(), unsafe).toBe("");
    }
  });

  it("reads a sibling Space subdomain from a same-deployment referrer", () => {
    const host = window.location.hostname;
    visit("/console/account");
    setReferrer(`https://work.${host}/settings`);
    expect(returnSpaceFromLocation()).toBe("work");

    setReferrer("https://evil.example/settings");
    expect(returnSpaceFromLocation()).toBe("");
    setReferrer(`http://${host}/settings`);
    expect(returnSpaceFromLocation()).toBe("");
    setReferrer(`https://a.b.${host}/settings`);
    expect(returnSpaceFromLocation()).toBe("");
    setReferrer("javascript:alert(1)");
    expect(returnSpaceFromLocation()).toBe("");
  });
});

describe("return Space memory", () => {
  it("keeps one Account's return Space apart from another's", () => {
    rememberReturnSpace("a1", "work");
    expect(returnSpaceForAccount("a1")).toBe("work");
    expect(returnSpaceForAccount("a2")).toBe("");
    rememberReturnSpace("a1", "../evil");
    expect(returnSpaceForAccount("a1")).toBe("work");
  });

  it("consumes the arrival for the Account, strips from, and keeps the rest of the address", () => {
    window.history.replaceState(
      { surface: "console", step: 2, entry: true },
      "",
      "/console/account?from=work&tab=1#top",
    );
    expect(consumeReturnSpace("a1")).toBe("work");
    expect(window.location.pathname).toBe("/console/account");
    expect(window.location.search).toBe("?tab=1");
    expect(window.location.hash).toBe("#top");
    expect(window.history.state).toEqual({ surface: "console", step: 2, entry: true });

    visit("/console/spaces");
    expect(consumeReturnSpace("a1")).toBe("work");
    expect(consumeReturnSpace("a2")).toBe("");
  });

  it("drops an untrusted arrival without remembering it", () => {
    visit("/console/account?from=bad.slug");
    expect(consumeReturnSpace("a1")).toBe("");
    expect(window.location.search).toBe("");
    expect(returnSpaceForAccount("a1")).toBe("");
  });
});
