import { describe, expect, it } from "vitest";

import { androidOpenHref, desktopOpenHref } from "./model";

describe("androidOpenHref", () => {
  it("encodes HTTPS Space URLs with paths and query parameters while stripping fragments", () => {
    expect(androidOpenHref("https://neha.example.com")).toBe(
      `neha://open?url=${encodeURIComponent("https://neha.example.com")}`,
    );
    expect(androidOpenHref("https://neha.example.com/")).toBe(
      `neha://open?url=${encodeURIComponent("https://neha.example.com")}`,
    );
    expect(androidOpenHref("https://alice.neha.example.com/c/h1?tab=files#secret")).toBe(
      `neha://open?url=${encodeURIComponent("https://alice.neha.example.com/c/h1?tab=files")}`,
    );
  });

  it("percent-encodes RFC-2396-illegal characters and stray % in path and query so Java URI accepts them", () => {
    const href = androidOpenHref(
      "https://neha.example.com/boards/a[1]?q=x|y^z{2}&p=50%off&end=100%&ok=a%20b",
    );
    expect(href).not.toBeNull();
    const decoded = decodeURIComponent((href as string).slice("neha://open?url=".length));
    expect(decoded).toBe(
      "https://neha.example.com/boards/a%5B1%5D?q=x%7Cy%5Ez%7B2%7D&p=50%25off&end=100%25&ok=a%20b",
    );
  });

  it("downgrades ephemeral auth and invitation routes to the bare HTTPS origin", () => {
    const expected = `neha://open?url=${encodeURIComponent("https://neha.example.com")}`;
    for (const path of [
      "/space-invite?token=abc",
      "/invite/123",
      "/register?code=xyz",
      "/connect?pair=nonce",
      "/login?return_to=%2Fc%2Fh1",
      "/setup#setup-token",
      "/reset?token=t",
      "/device?code=ABCD-EFGH",
    ]) {
      expect(androidOpenHref(`https://neha.example.com${path}`)).toBe(expected);
    }
  });

  it("rejects non-HTTPS, credentials, loopback hosts, /__auth paths, and invalid URLs", () => {
    expect(androidOpenHref("http://neha.example.com")).toBeNull();
    expect(androidOpenHref("https://user:pass@neha.example.com/c/h1")).toBeNull();
    expect(androidOpenHref("https://127.0.0.1:7337/c/h1")).toBeNull();
    expect(androidOpenHref("https://localhost/c/h1")).toBeNull();
    expect(androidOpenHref("https://neha.example.com/__auth")).toBeNull();
    expect(androidOpenHref("https://neha.example.com/__auth/callback?code=1")).toBeNull();
    expect(androidOpenHref("not a url")).toBeNull();
    expect(androidOpenHref("")).toBeNull();
  });

  it("falls back to the bare origin when the encoded deep link exceeds 2048 characters", () => {
    const longPath = `/c/${"a".repeat(2100)}`;
    expect(androidOpenHref(`https://neha.example.com${longPath}`)).toBe(
      `neha://open?url=${encodeURIComponent("https://neha.example.com")}`,
    );
  });
});

describe("desktopOpenHref", () => {
  it("encodes the origin and optional add-computer action", () => {
    expect(desktopOpenHref("https://neha.example.com")).toBe(
      `neha://open?origin=${encodeURIComponent("https://neha.example.com")}`,
    );
    expect(desktopOpenHref("https://neha.example.com", { action: "add-computer" })).toBe(
      `neha://open?origin=${encodeURIComponent("https://neha.example.com")}&action=add-computer`,
    );
  });
});
