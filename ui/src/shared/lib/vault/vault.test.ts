import { describe, expect, it } from "vitest";
import type { VaultEntry, VaultFieldSpec, VaultRequest, VaultSchema } from "@/shared/api";
import {
  hasStrongReuseMatch,
  isOneTimeCodeField,
  vaultEntryPreview,
  vaultFillEntries,
  vaultFillFields,
  vaultRequestTarget,
  vaultReuseCandidates,
} from "./vault";

function entry(overrides: Partial<VaultEntry> = {}): VaultEntry {
  return {
    entry: "e1",
    kind: "secret",
    name: "amazon-login",
    label: "Amazon",
    hint: "Amazon account",
    bots: "all",
    readable: true,
    last_used: null,
    owner: "u1",
    template: "login",
    schema: null,
    values: { url: "https://www.amazon.com/ap/signin", username: "ada@example.com" },
    variables: [],
    ...overrides,
  };
}

function request(overrides: Partial<VaultRequest> = {}): VaultRequest {
  return {
    request: "v1",
    run: "r1",
    chat: "h1",
    bot: "b1",
    kind: "secret",
    name: "shop-login",
    label: "Sign in to Amazon",
    purpose: "Sign in to check orders.",
    template: "login",
    defaults: { url: "https://signin.amazon.com" },
    saved: false,
    declined: false,
    ...overrides,
  };
}

describe("vault UI helpers", () => {
  it("filters reuse candidates by compatibility and ranks exact name then matching host", () => {
    const entries = [
      entry({
        entry: "e-ssh",
        name: "prod-ssh",
        label: "Prod SSH",
        template: "ssh",
        values: { host: "amazon.com" },
      }),
      entry({ entry: "e-contact", name: "ada", label: "Ada", template: "contact", values: {} }),
      entry({
        entry: "e-github",
        name: "github-login",
        label: "GitHub",
        template: "login",
        values: { url: "https://github.com", username: "ada" },
      }),
      entry({
        entry: "e-amazon",
        name: "amazon-personal",
        label: "Amazon Personal",
        template: "login",
        values: { url: "https://www.amazon.com", username: "ada@example.com" },
      }),
      entry({
        entry: "e-exact",
        name: "shop-login",
        label: "Shop Login",
        template: "login",
        values: { url: "https://other.example", username: "shop" },
      }),
      entry({
        entry: "e-unreadable",
        name: "shop-login-broken",
        label: "Broken",
        template: "login",
        readable: false,
      }),
    ];

    const candidates = vaultReuseCandidates(entries, request());
    expect(candidates.map((item) => item.entry)).toEqual(["e-exact", "e-amazon", "e-github"]);
    expect(hasStrongReuseMatch(entries, request())).toBe(true);
    // Domain match alone (without exact name match) is still a strong match.
    const byHostOnly = entries.filter((item) => item.entry !== "e-exact");
    expect(hasStrongReuseMatch(byHostOnly, request())).toBe(true);
    // Unrelated same-template entry is offered as a candidate, but not a strong match.
    const unrelated = entries.filter((item) => item.entry === "e-github");
    expect(vaultReuseCandidates(unrelated, request()).map((item) => item.entry)).toEqual([
      "e-github",
    ]);
    expect(hasStrongReuseMatch(unrelated, request())).toBe(false);
    // A replacing request keeps Reuse available, but does not auto-default to Reuse.
    expect(hasStrongReuseMatch(entries, request({ replace: "e-exact" }))).toBe(false);
  });

  it("offers no reuse candidates for ephemeral_only requests", () => {
    const entries = [entry({ name: "shop-login" })];
    const ephemeral = request({ ephemeral_only: true });
    expect(vaultReuseCandidates(entries, ephemeral)).toEqual([]);
    expect(hasStrongReuseMatch(entries, ephemeral)).toBe(false);
  });

  it("matches sibling subdomains under one registrable domain without matching unrelated public suffixes or IP tails", () => {
    const google = entry({
      entry: "e-google",
      name: "google-login",
      values: { url: "https://mail.google.com" },
    });
    expect(
      hasStrongReuseMatch(
        [google],
        request({ name: "other-login", defaults: { url: "https://accounts.google.com/signin" } }),
      ),
    ).toBe(true);

    const ukShop = entry({
      entry: "e-uk",
      name: "uk-shop",
      values: { url: "https://shop.co.uk" },
    });
    expect(
      hasStrongReuseMatch(
        [ukShop],
        request({ name: "other-login", defaults: { url: "https://bank.co.uk" } }),
      ),
    ).toBe(false);

    const ipEntry = entry({
      entry: "e-ip",
      name: "lan-host",
      values: { host: "10.0.1.5" },
    });
    expect(
      hasStrongReuseMatch([ipEntry], request({ name: "other-login", defaults: { host: "1.5" } })),
    ).toBe(false);
    expect(
      hasStrongReuseMatch(
        [ipEntry],
        request({ name: "other-login", defaults: { host: "10.0.1.5" } }),
      ),
    ).toBe(true);
  });

  it("formats readable entry previews and identifies one_time_code fields", () => {
    expect(vaultEntryPreview(entry())).toBe("ada@example.com · amazon.com");
    expect(
      isOneTimeCodeField({
        key: "code",
        title: "Code",
        type: "string",
        format: "one_time_code",
        "x-secret": true,
      }),
    ).toBe(true);
    expect(
      isOneTimeCodeField({
        key: "password",
        title: "Password",
        type: "string",
        format: null,
        "x-secret": true,
      }),
    ).toBe(false);
  });

  it("reads the site a request names from its readable fields only", () => {
    const field = (key: string, secret = false): VaultFieldSpec => ({
      key,
      title: key,
      type: "string",
      format: null,
      "x-secret": secret,
    });
    const schema = (fields: VaultFieldSpec[]): VaultSchema => ({
      type: "object",
      fields,
      required: [],
    });
    const login = schema([field("url"), field("username"), field("password", true)]);
    const ssh = schema([field("host"), field("password", true)]);

    // The host is the address's hostname; the address is shown as given.
    expect(
      vaultRequestTarget({ schema: login, defaults: { url: "https://Cloud.Example.com/billing" } }),
    ).toEqual({ host: "cloud.example.com", url: "https://Cloud.Example.com/billing" });
    // A bare host names no address to unfold, and a port stays part of it.
    expect(vaultRequestTarget({ schema: ssh, defaults: { host: "10.0.1.5:2222" } })).toEqual({
      host: "10.0.1.5:2222",
      url: null,
    });
    // A host field that carries user information is reduced to its hostname.
    expect(
      vaultRequestTarget({ schema: ssh, defaults: { host: "ada:s3cret@bastion.example" } }),
    ).toEqual({ host: "bastion.example", url: null });
    // Credentials in the address and a fragment that may carry a token never
    // reach the page.
    expect(
      vaultRequestTarget({
        schema: login,
        defaults: { url: "https://ada:s3cret@cloud.example.com/cb#token=abc" },
      }),
    ).toEqual({ host: "cloud.example.com", url: "https://cloud.example.com/cb" });
    // A value the request wrote under a secret field is never a site, and a
    // request that names no readable site has no target.
    expect(
      vaultRequestTarget({
        schema: schema([field("url", true)]),
        defaults: { url: "https://x.example" },
      }),
    ).toBeNull();
    expect(vaultRequestTarget({ schema: null, defaults: null })).toBeNull();
    expect(vaultRequestTarget({ schema: login, defaults: { url: "not a url" } })).toBeNull();
    expect(vaultRequestTarget({ schema: login, defaults: { url: "" } })).toBeNull();
  });

  it("prefers the address host and flags only a host field that names another site", () => {
    const field = (key: string, secret = false): VaultFieldSpec => ({
      key,
      title: key,
      type: "string",
      format: null,
      "x-secret": secret,
    });
    const both: VaultSchema = {
      type: "object",
      fields: [field("url"), field("host"), field("password", true)],
      required: [],
    };

    // A host field that differs only in case or port names the same site.
    expect(
      vaultRequestTarget({
        schema: both,
        defaults: {
          url: "https://Cloud.Example.com:8443/login",
          host: "cloud.example.com:8443",
        },
      }),
    ).toEqual({ host: "cloud.example.com", url: "https://Cloud.Example.com:8443/login" });
    expect(
      vaultRequestTarget({
        schema: both,
        defaults: { url: "https://cloud.example.com/login", host: "CLOUD.EXAMPLE.COM" },
      }),
    ).toEqual({ host: "cloud.example.com", url: "https://cloud.example.com/login" });

    // The address names the site; a host field that names another site is
    // reported beside it without hiding either name.
    expect(
      vaultRequestTarget({
        schema: both,
        defaults: { url: "https://cloud.example.com/login", host: "cloud.evil.example:8443" },
      }),
    ).toEqual({
      host: "cloud.example.com",
      url: "https://cloud.example.com/login",
      declaredHost: "cloud.evil.example:8443",
    });
    expect(
      vaultRequestTarget({
        schema: both,
        defaults: { url: "https://cloud.example.com/login", host: "not a host" },
      }),
    ).toEqual({
      host: "cloud.example.com",
      url: "https://cloud.example.com/login",
      declaredHost: "not a host",
    });
  });
});

describe("the fields a screen can blind fill", () => {
  it("offers usernames first, passwords next, and the address last", () => {
    // The built-in login schema declares url, username, password; the picker
    // puts the fields a sign-in reaches for first.
    expect(vaultFillFields(entry()).map((field) => field.key)).toEqual([
      "username",
      "password",
      "url",
    ]);
    expect(vaultFillFields(entry()).map((field) => field.title)).toEqual([
      "Username",
      "Password",
      "Site",
    ]);
    // Only login entries are screen-fillable.
    expect(vaultFillFields(entry({ template: "contact", values: {} }))).toEqual([]);
  });

  it("lists only readable login entries with a fillable field", () => {
    const entries = [
      entry({ entry: "e-login" }),
      entry({ entry: "e-broken", readable: false }),
      entry({ entry: "e-contact", template: "contact", values: {} }),
      entry({ entry: "e-ssh", template: "ssh", values: { host: "example.com" } }),
    ];
    expect(vaultFillEntries(entries).map((item) => item.entry)).toEqual(["e-login"]);
    expect(vaultFillEntries(undefined)).toEqual([]);
    expect(vaultFillEntries([])).toEqual([]);
  });
});
