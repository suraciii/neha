import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import type {
  VaultEntry,
  VaultFieldSpec,
  VaultRequest,
  VaultSchema,
  VaultTemplate,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  cardSummary,
  credentialDialogSchema,
  detectCardBrand,
  formatCardExpiryInput,
  formatCardNumberInput,
  hasStrongReuseMatch,
  isCardExpired,
  isOneTimeCodeField,
  isValidCardLuhn,
  parseCardExpiryInput,
  vaultDefaults,
  vaultEntryPreview,
  vaultFillEntries,
  vaultFillFields,
  vaultHasMissingRequired,
  vaultPublicValues,
  vaultRequestSchema,
  vaultRequestTarget,
  vaultReuseCandidates,
  vaultTemplateSchema,
  vaultValidationErrors,
} from "./vault";

afterEach(() => {
  flush(() => setLocale("en-US"));
});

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
    expect(candidates.map((item) => item.entry)).toEqual(["e-exact", "e-amazon"]);
    expect(hasStrongReuseMatch(entries, request())).toBe(true);
    // Domain match alone (without exact name match) is still a strong match.
    const byHostOnly = entries.filter((item) => item.entry !== "e-exact");
    expect(hasStrongReuseMatch(byHostOnly, request())).toBe(true);
    // An unrelated same-template entry is not offered when the request names a site.
    const unrelated = entries.filter((item) => item.entry === "e-github");
    expect(vaultReuseCandidates(unrelated, request())).toEqual([]);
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

  it("resolves built-in, custom, and legacy request schemas and reads built-in targets without an inline schema", () => {
    const builtIns: VaultTemplate[] = ["secret", "ssh", "login", "database", "contact", "card"];
    for (const template of builtIns) {
      expect(vaultRequestSchema({ template, schema: null })).toEqual(vaultTemplateSchema(template));
    }

    flush(() => setLocale("zh-CN"));
    const zhSsh = vaultRequestSchema({ template: "ssh", schema: null });
    expect(zhSsh?.fields.find((field) => field.key === "host")?.title).toBe("主机");
    expect(zhSsh?.fields.find((field) => field.key === "private_key")?.title).toBe("私钥");
    flush(() => setLocale("en-US"));

    const customSchema: VaultSchema = {
      type: "object",
      fields: [{ key: "token", title: "Token", type: "string", format: null, "x-secret": true }],
      required: ["token"],
    };
    expect(vaultRequestSchema({ template: "custom", schema: customSchema })).toBe(customSchema);
    expect(vaultRequestSchema({ template: "custom", schema: null })).toBeNull();
    expect(vaultRequestSchema({ template: null, schema: null })).toBeNull();
    expect(vaultRequestSchema({ template: undefined, schema: undefined })).toBeNull();

    // Built-in templates carry no inline schema on the wire, yet still name
    // their readable target host/url.
    expect(
      vaultRequestTarget({
        template: "login",
        schema: null,
        defaults: { url: "https://cloud.example.com/login" },
      }),
    ).toEqual({ host: "cloud.example.com", url: "https://cloud.example.com/login" });
    expect(
      vaultRequestTarget({
        template: "ssh",
        schema: null,
        defaults: { host: "10.0.1.5:2222" },
      }),
    ).toEqual({ host: "10.0.1.5:2222", url: null });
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
    // Contacts with no populated fields offer nothing; populated contacts offer their details.
    expect(vaultFillFields(entry({ template: "contact", values: {} }))).toEqual([]);
    expect(
      vaultFillFields(
        entry({
          template: "contact",
          values: { contact: "Ada", phone: "+15550100" },
        }),
      ).map((field) => field.key),
    ).toEqual(["contact", "phone"]);

    // Payment cards offer checkout fields in order: card number, expiry, CVV, holder, billing address.
    expect(
      vaultFillFields(
        entry({
          template: "card",
          values: {
            brand: "Visa",
            last4: "4242",
            exp_month: 8,
            exp_year: 2028,
            cardholder_name: "Ada Lovelace",
          },
        }),
      ).map((field) => field.key),
    ).toEqual(["card_number", "expiry", "cvv", "cardholder_name"]);
  });

  it("lists only readable login, card, and populated contact entries", () => {
    const entries = [
      entry({ entry: "e-login" }),
      entry({
        entry: "e-card",
        template: "card",
        values: { brand: "Visa", last4: "4242", exp_month: 8, exp_year: 2028 },
      }),
      entry({ entry: "e-broken", readable: false }),
      entry({ entry: "e-contact-empty", template: "contact", values: {} }),
      entry({
        entry: "e-contact",
        template: "contact",
        values: { contact: "Ada", email: "ada@example.com" },
      }),
      entry({ entry: "e-ssh", template: "ssh", values: { host: "example.com" } }),
    ];
    expect(vaultFillEntries(entries).map((item) => item.entry)).toEqual([
      "e-login",
      "e-card",
      "e-contact",
    ]);
    expect(vaultFillEntries(undefined)).toEqual([]);
    expect(vaultFillEntries([])).toEqual([]);
  });

  it("offers a custom entry's single-line public and secret fields in schema order", () => {
    const schema: VaultSchema = {
      type: "object",
      fields: [
        { key: "name", title: "Name", type: "string", format: null },
        { key: "phone", title: "Phone", type: "string", format: null },
        {
          key: "id_number",
          title: "ID number",
          type: "string",
          format: "plain_secret",
          "x-secret": true,
        },
        { key: "notes", title: "Notes", type: "string", format: "multiline" },
        { key: "vip", title: "VIP", type: "boolean", format: null },
        { key: "age", title: "Age", type: "integer", format: null },
      ],
      required: [],
    };
    const custom = entry({
      entry: "e-custom",
      name: "patient",
      label: "Patient",
      template: "custom",
      schema,
      values: { name: "Ada", phone: "", age: 42 },
    });
    expect(vaultFillFields(custom)).toEqual([
      { key: "name", title: "Name" },
      { key: "id_number", title: "ID number" },
      { key: "age", title: "Age" },
    ]);
    expect(vaultFillEntries([custom]).map((item) => item.entry)).toEqual(["e-custom"]);
    expect(
      vaultFillFields(
        entry({ template: "custom", schema, values: { name: "Ada", age: Number.NaN } }),
      ).map((field) => field.key),
    ).toEqual(["name", "id_number"]);
  });
});

describe("payment card formatting and validation helpers", () => {
  it("formats card numbers, detects brands, validates Luhn, and parses expiry", () => {
    expect(formatCardNumberInput("4242424242424242")).toBe("4242 4242 4242 4242");
    expect(formatCardNumberInput("378282246310005")).toBe("3782 822463 10005");
    expect(detectCardBrand("4242")).toBe("Visa");
    expect(detectCardBrand("5555")).toBe("Mastercard");
    expect(detectCardBrand("3782")).toBe("American Express");
    expect(detectCardBrand("6221")).toBe("UnionPay");
    expect(isValidCardLuhn("4242 4242 4242 4242")).toBe(true);
    expect(isValidCardLuhn("4242 4242 4242 4243")).toBe(false);

    expect(formatCardExpiryInput("0828")).toBe("08 / 28");
    expect(formatCardExpiryInput("4")).toBe("04 / ");
    expect(formatCardExpiryInput("08/2028")).toBe("08 / 28");
    // Backspacing through the auto-inserted " / " separator never traps the cursor.
    expect(formatCardExpiryInput("08 / ", "08 / 2")).toBe("08");
    expect(formatCardExpiryInput("08 /", "08 / ")).toBe("08");
    expect(formatCardExpiryInput("0", "08")).toBe("0");
    expect(formatCardExpiryInput("", "0")).toBe("");
    expect(formatCardExpiryInput("04 /", "04 / ")).toBe("04");
    expect(parseCardExpiryInput("08 / 28")).toEqual({ month: 8, year: 2028 });
    expect(parseCardExpiryInput("13 / 28")).toBeNull();

    const now = new Date(2026, 11, 1); // December 2026
    expect(isCardExpired({ exp_month: 11, exp_year: 2026 }, now)).toBe(true);
    expect(isCardExpired({ exp_month: 12, exp_year: 2026 }, now)).toBe(false);
    // An expired card is rejected on create, but allowed when editing unrelated metadata.
    const cardSchema = vaultTemplateSchema("card")!;
    const publicCardSchema = {
      type: "object" as const,
      fields: cardSchema.fields.filter(
        (f) => f["x-secret"] !== true && f.key !== "brand" && f.key !== "last4",
      ),
      required: ["exp_month", "exp_year"],
    };
    expect(
      vaultValidationErrors(publicCardSchema, { exp_month: 1, exp_year: 2020 }, {}).exp_month,
    ).toBeTruthy();
    expect(
      vaultValidationErrors(
        publicCardSchema,
        { exp_month: 1, exp_year: 2020 },
        {},
        { allowExpired: true },
      ),
    ).toEqual({});
    expect(
      vaultValidationErrors(
        publicCardSchema,
        { exp_month: 13, exp_year: 2030 },
        {},
        { allowExpired: true },
      ).exp_month,
    ).toBeTruthy();
    expect(
      cardSummary(
        entry({
          template: "card",
          values: { brand: "Visa", last4: "2452", exp_month: 8, exp_year: 2028 },
        }),
      ),
    ).toBe("Visa · •••• 2452 · 08/28");
  });
});

describe("secure form helpers", () => {
  it("orders the dialog login schema without changing the template schema", () => {
    const dialog = credentialDialogSchema({ template: "login", schema: null });
    expect(dialog?.fields.map((field) => field.key)).toEqual(["username", "password", "url"]);
    expect(dialog?.fields.find((field) => field.key === "url")?.title).toBe("Site");
    expect(dialog?.required).toEqual(["url", "username", "password"]);
    const template = vaultTemplateSchema("login");
    expect(template?.fields.map((field) => field.key)).toEqual(["url", "username", "password"]);
    expect(template?.fields[0]?.title).toBe("Site");

    flush(() => setLocale("zh-CN"));
    expect(
      credentialDialogSchema({ template: "login", schema: null })?.fields.find(
        (field) => field.key === "url",
      )?.title,
    ).toBe("站点");
    expect(vaultTemplateSchema("login")?.fields[0]?.title).toBe("站点");
    flush(() => setLocale("en-US"));

    const custom: VaultSchema = {
      type: "object",
      fields: [{ key: "token", title: "Token", type: "string", format: null, "x-secret": true }],
      required: ["token"],
    };
    expect(credentialDialogSchema({ template: "custom", schema: custom })).toBe(custom);
    expect(
      credentialDialogSchema({ template: "ssh", schema: null })?.fields.map((field) => field.key),
    ).toEqual(["host", "port", "username", "private_key", "passphrase", "password"]);
  });

  it("prefills readable fields by request default, replaced value, then schema default", () => {
    const ssh = vaultTemplateSchema("ssh")!;
    expect(
      vaultDefaults(
        ssh,
        { host: "request.example" },
        { host: "fallback.example", port: 2200, username: "ada", password: "never" },
      ),
    ).toEqual({ host: "request.example", port: 2200, username: "ada" });
    // An explicit empty request default is a value, not an absence.
    const login = vaultTemplateSchema("login")!;
    expect(
      vaultDefaults(login, { url: "" }, { url: "https://fallback.example", username: "ada" }),
    ).toEqual({ url: "", username: "ada" });
  });

  it("emits null only for cleared optional public fields of a replacing write", () => {
    const schema: VaultSchema = {
      type: "object",
      fields: [
        { key: "name", title: "Name", type: "string", format: null },
        { key: "nickname", title: "Nickname", type: "string", format: null },
        { key: "note", title: "Note", type: "string", format: null },
        { key: "secret", title: "Secret", type: "string", format: null, "x-secret": true },
      ],
      required: ["name"],
    };
    expect(
      vaultPublicValues(
        schema,
        { name: "Ada", nickname: "", note: undefined },
        { clearFrom: { name: "old", nickname: "old nick", note: "old note", secret: "old" } },
      ),
    ).toEqual({ name: "Ada", nickname: null, note: null });
    // A cleared required field stays absent instead of sending null.
    expect(vaultPublicValues(schema, { name: "" }, { clearFrom: { name: "old" } })).toEqual({});
    expect(vaultPublicValues(schema, { name: "Ada", nickname: "" })).toEqual({ name: "Ada" });
  });

  it("excludes Space-derived card fields in vaultDefaults and vaultPublicValues while keeping custom brand fields", () => {
    const cardSchema = vaultTemplateSchema("card");
    if (!cardSchema) throw new Error("expected built-in card schema");
    expect(
      vaultDefaults(
        cardSchema,
        { brand: "Spoof", last4: "0000", billing_city: "Paris" },
        {
          brand: "Visa",
          last4: "4242",
          exp_month: 8,
          exp_year: 2028,
          cardholder_name: "Ada Lovelace",
        },
      ),
    ).toEqual({
      exp_month: 8,
      exp_year: 2028,
      cardholder_name: "Ada Lovelace",
      billing_city: "Paris",
    });

    expect(
      vaultPublicValues(
        cardSchema,
        {
          exp_month: 11,
          exp_year: 2030,
          brand: "Spoof",
          last4: "0000",
          cardholder_name: "",
        },
        {
          clearFrom: {
            brand: "Visa",
            last4: "4242",
            exp_month: 8,
            exp_year: 2028,
            cardholder_name: "Ada Lovelace",
          },
        },
      ),
    ).toEqual({
      exp_month: 11,
      exp_year: 2030,
      cardholder_name: null,
    });

    const customSchema: VaultSchema = {
      type: "object",
      fields: [
        { key: "brand", title: "Brand", type: "string", format: null },
        { key: "token", title: "Token", type: "string", format: null, "x-secret": true },
      ],
      required: ["token"],
    };
    expect(vaultDefaults(customSchema, { brand: "Acme" })).toEqual({ brand: "Acme" });
    expect(vaultPublicValues(customSchema, { brand: "Acme" })).toEqual({ brand: "Acme" });
    expect(
      vaultPublicValues(customSchema, { brand: "" }, { clearFrom: { brand: "Acme" } }),
    ).toEqual({ brand: null });
  });

  it("reports missing required fields and an all-empty secret group", () => {
    const login = vaultTemplateSchema("login")!;
    expect(vaultHasMissingRequired(login, { url: "https://x.example", username: "ada" }, {})).toBe(
      true,
    );
    expect(
      vaultHasMissingRequired(
        login,
        { url: "https://x.example", username: "ada" },
        { password: "" },
      ),
    ).toBe(true);
    // Spaces may be a real password: a secret is never trimmed.
    expect(
      vaultHasMissingRequired(
        login,
        { url: "https://x.example", username: "ada" },
        { password: " " },
      ),
    ).toBe(false);
    // A whitespace-only readable field is still empty.
    expect(
      vaultHasMissingRequired(
        login,
        { url: "https://x.example", username: "   " },
        { password: "pw" },
      ),
    ).toBe(true);
    const ssh = vaultTemplateSchema("ssh")!;
    expect(vaultHasMissingRequired(ssh, { host: "h", username: "u" }, {})).toBe(true);
    expect(vaultHasMissingRequired(ssh, { host: "h", username: "u" }, { passphrase: "p" })).toBe(
      false,
    );
    const contact = vaultTemplateSchema("contact")!;
    expect(vaultHasMissingRequired(contact, {}, {})).toBe(true);
    expect(vaultHasMissingRequired(contact, { contact: "Ada" }, {})).toBe(false);
  });

  it("keeps only same-name or same-domain reuse candidates when a request names a site", () => {
    const cloudflare = request({
      name: "cloudflare-login",
      defaults: { url: "https://dash.cloudflare.com/login" },
    });
    const taobao = entry({
      entry: "e-taobao",
      name: "taobao-login",
      template: "login",
      values: { url: "https://www.taobao.com" },
    });
    expect(vaultReuseCandidates([taobao], cloudflare)).toEqual([]);
    expect(hasStrongReuseMatch([taobao], cloudflare)).toBe(false);
    const sameDomain = entry({
      entry: "e-domain",
      name: "cloudflare-other",
      template: "login",
      values: { url: "https://accounts.cloudflare.com/login" },
    });
    const sameName = entry({
      entry: "e-name",
      name: "cloudflare-login",
      template: "login",
      values: { url: "https://other.example" },
    });
    expect(
      vaultReuseCandidates([taobao, sameDomain, sameName], cloudflare).map((item) => item.entry),
    ).toEqual(["e-name", "e-domain"]);
    // A replacing request drops the replaced entry when the asking Bot already
    // has access, and keeps it otherwise.
    const replacing = request({ replace: "e-domain", bot: "b1" });
    expect(vaultReuseCandidates([sameDomain], replacing)).toEqual([]);
    const notYetAllowed = { ...sameDomain, bots: { chosen: ["b2"] } };
    expect(vaultReuseCandidates([notYetAllowed], replacing).map((item) => item.entry)).toEqual([
      "e-domain",
    ]);
    // The replaced entry's own values supply the host when defaults name none.
    const fallback = request({
      name: "cloudflare-login",
      defaults: {},
      replace: "e-old",
      bot: "b1",
    });
    const old = entry({
      entry: "e-old",
      name: "cloudflare-login",
      template: "login",
      bots: { chosen: ["b2"] },
      values: { url: "https://dash.cloudflare.com/login" },
    });
    expect(
      vaultReuseCandidates([old, taobao, sameDomain], fallback).map((item) => item.entry),
    ).toEqual(["e-old", "e-domain"]);
  });

  it("keeps same-template reuse for card and contact requests with no site host", () => {
    const cardRequest = request({
      template: "card",
      schema: vaultTemplateSchema("card"),
      name: "travel-card",
      defaults: {},
      bot: "b1",
    });
    const cardEntry = entry({
      entry: "e-card",
      name: "other-card",
      template: "card",
      values: { exp_month: 12, exp_year: 2030 },
    });
    expect(vaultReuseCandidates([cardEntry], cardRequest).map((item) => item.entry)).toEqual([
      "e-card",
    ]);
    const contactRequest = request({
      template: "contact",
      schema: vaultTemplateSchema("contact"),
      name: "ada",
      defaults: {},
      bot: "b1",
    });
    const contactEntry = entry({
      entry: "e-contact",
      name: "other-contact",
      template: "contact",
      values: { contact: "Ada" },
    });
    expect(vaultReuseCandidates([contactEntry], contactRequest).map((item) => item.entry)).toEqual([
      "e-contact",
    ]);
  });
});
