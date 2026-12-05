import { describe, expect, it } from "vitest";

import { readInvitationLink } from "./invitationLink";

const root = "https://app.example";

describe("readInvitationLink", () => {
  it("reads an absolute Space invitation", () => {
    expect(readInvitationLink("https://app.example/space-invite#space-token", root)).toEqual({
      kind: "space",
      url: "https://app.example/space-invite#space-token",
    });
  });

  it("reads an absolute Account invitation", () => {
    expect(readInvitationLink("https://app.example/invite#account-token", root)).toEqual({
      kind: "account",
      url: "https://app.example/invite#account-token",
    });
  });

  it("resolves the relative path against the deployment root", () => {
    expect(readInvitationLink("/space-invite#space-token", root)).toEqual({
      kind: "space",
      url: "https://app.example/space-invite#space-token",
    });
    expect(readInvitationLink("/invite#account-token", root)).toEqual({
      kind: "account",
      url: "https://app.example/invite#account-token",
    });
  });

  it("accepts the invitation path with one trailing slash", () => {
    expect(readInvitationLink("https://app.example/space-invite/#space-token", root)).toEqual({
      kind: "space",
      url: "https://app.example/space-invite/#space-token",
    });
    expect(readInvitationLink("https://app.example/invite/#account-token", root)).toEqual({
      kind: "account",
      url: "https://app.example/invite/#account-token",
    });
  });

  it("trims the pasted value", () => {
    expect(readInvitationLink("  /invite#account-token\n", root)).toEqual({
      kind: "account",
      url: "https://app.example/invite#account-token",
    });
  });

  it("rejects a link on another origin", () => {
    expect(readInvitationLink("https://other.example/space-invite#space-token", root)).toBeNull();
    expect(readInvitationLink("//other.example/invite#account-token", root)).toBeNull();
  });

  it("rejects a link to another path", () => {
    for (const value of [
      "https://app.example/",
      "https://app.example/spaces/space-invite#space-token",
      "https://app.example/space-invite/extra#space-token",
      "https://app.example/space-invite//#space-token",
      "https://app.example/Invite#account-token",
    ]) {
      expect(readInvitationLink(value, root)).toBeNull();
    }
  });

  it("rejects a link without a token", () => {
    expect(readInvitationLink("https://app.example/invite", root)).toBeNull();
    expect(readInvitationLink("https://app.example/invite#", root)).toBeNull();
    expect(readInvitationLink("https://app.example/invite# ", root)).toBeNull();
  });

  it("rejects an empty value", () => {
    expect(readInvitationLink("", root)).toBeNull();
    expect(readInvitationLink("   ", root)).toBeNull();
  });

  it("rejects a link that is not http or https", () => {
    expect(readInvitationLink("ftp://app.example/space-invite#space-token", root)).toBeNull();
    expect(readInvitationLink("file:///invite#account-token", root)).toBeNull();
  });

  it("rejects a link carrying user information", () => {
    expect(readInvitationLink("https://owner@app.example/invite#account-token", root)).toBeNull();
    expect(
      readInvitationLink("https://owner:secret@app.example/invite#account-token", root),
    ).toBeNull();
  });

  it("rejects a link carrying a query", () => {
    expect(
      readInvitationLink("https://app.example/space-invite?token=secret#space-token", root),
    ).toBeNull();
    expect(readInvitationLink("/invite?next=/spaces#account-token", root)).toBeNull();
  });

  it("rejects an unusable deployment root", () => {
    expect(readInvitationLink("/invite#account-token", null)).toBeNull();
    expect(readInvitationLink("https://app.example/invite#account-token", null)).toBeNull();
    for (const badRoot of ["", "not a URL", "/relative", "ftp://app.example"]) {
      expect(readInvitationLink("/invite#account-token", badRoot)).toBeNull();
    }
  });

  it("keeps an encoded token in the returned URL", () => {
    expect(readInvitationLink("https://app.example/invite#token%2F123", root)).toEqual({
      kind: "account",
      url: "https://app.example/invite#token%2F123",
    });
  });
});
