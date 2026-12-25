// The Vault templates the browser renders before a write: which templates the
// add menu offers, the name rule a write must meet, and the readable or
// write-only half of one entry's schema. The built-in schema shapes themselves
// live in the shared Vault rules, because a Bot's panel reads the same titles.
// The Space validates every write: these shapes decide what a form offers, not
// what a save accepts.

import type { VaultEntry, VaultSchema, VaultTemplate } from "@/shared/api";
import {
  cardDefaultLabel,
  detectCardBrand,
  isCardDerivedField,
  isSecretField,
  normalizeCardDigits,
  vaultEntrySchema,
} from "@/shared/lib/vault";

/** The first menu choices each have their own filter and empty-state action. */
export const PRIMARY_TEMPLATES = ["login", "card", "contact"] as const satisfies VaultTemplate[];
export const OTHER_TEMPLATES = [
  "secret",
  "ssh",
  "database",
  "custom",
] as const satisfies VaultTemplate[];
export const VAULT_CATEGORIES = ["all", ...PRIMARY_TEMPLATES, "secrets"] as const;
export type VaultCategory = (typeof VAULT_CATEGORIES)[number];

/** Everyday consumer templates hide internal technical slugs and lead with fields. */
export function isConsumerTemplate(template: VaultTemplate | null | undefined): boolean {
  return template === "login" || template === "card" || template === "contact";
}

/** The template a row acts as. A record written before templates holds a single
 * secret value, which the secret template now names. */
export function effectiveTemplate(entry: VaultEntry): VaultTemplate | null {
  if (entry.template != null) return entry.template;
  return entry.kind === "secret" ? "secret" : null;
}

/** The group one entry belongs to. */
export function vaultCategoryOf(entry: VaultEntry): Exclude<VaultCategory, "all"> {
  const template = effectiveTemplate(entry);
  return PRIMARY_TEMPLATES.find((item) => item === template) ?? "secrets";
}

/** The longest entry name the Space accepts, in UTF-8 bytes. */
const MAX_NAME_BYTES = 64;

// The name a Bot's environment variables derive from: lower-case words joined
// by hyphens. A label with no ASCII letters yields an empty name the User fills
// in by hand; the field is editable for exactly that case.
export function vaultNameFromLabel(label: string): string {
  const slug = label
    .toLowerCase()
    .normalize("NFKD")
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, MAX_NAME_BYTES);
  return slug.replace(/-+$/g, "");
}

// The Space's name rule, checked here so a form can say it before a save.
export function validVaultName(name: string): boolean {
  return (
    name.length > 0 &&
    new TextEncoder().encode(name).length <= MAX_NAME_BYTES &&
    /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/.test(name)
  );
}

function hostSlugFromUrl(raw: unknown): string {
  if (typeof raw !== "string") return "";
  const trimmed = raw.trim();
  if (trimmed === "") return "";
  try {
    const parsed = new URL(trimmed.includes("://") ? trimmed : `https://${trimmed}`);
    return parsed.hostname.toLowerCase().replace(/^www\./, "");
  } catch {
    return trimmed;
  }
}

/** Derives a human default label for everyday entries when the User omits one. */
export function defaultConsumerLabel(
  template: VaultTemplate,
  values: Record<string, unknown>,
  secrets: Record<string, string>,
): string {
  if (template === "card") {
    const digits = normalizeCardDigits(secrets.card_number ?? "");
    const brand = detectCardBrand(digits);
    const last4 = digits.slice(-4);
    return cardDefaultLabel(brand, last4);
  }
  if (template === "login") {
    const host = hostSlugFromUrl(values.url);
    if (host !== "") return host;
    if (typeof values.username === "string" && values.username.trim() !== "") {
      return values.username.trim();
    }
  }
  if (template === "contact") {
    if (typeof values.contact === "string" && values.contact.trim() !== "") {
      return values.contact.trim();
    }
  }
  return "";
}

/** Reserved shell environment variable prefixes enforced by the Space. */
const RESERVED_SLUG_PREFIXES = [
  "ld",
  "dyld",
  "git-config",
  "npm-config",
  "neha",
  "plugin",
] as const;

function hasReservedSlugPrefix(slug: string): boolean {
  return RESERVED_SLUG_PREFIXES.some((prefix) => slug === prefix || slug.startsWith(`${prefix}-`));
}

/** Generates a valid, unique ASCII slug for consumer entries so non-technical
 * Users never have to invent an identifier (even with non-ASCII labels). */
export function generateVaultSlug(
  template: VaultTemplate,
  label: string,
  values: Record<string, unknown>,
  secrets: Record<string, string>,
  existingNames: ReadonlySet<string>,
): string {
  let base = "";
  if (template === "card") {
    const digits = normalizeCardDigits(secrets.card_number ?? "");
    const brand = vaultNameFromLabel(detectCardBrand(digits) ?? "card");
    const last4 = digits.slice(-4);
    const labelSlug = vaultNameFromLabel(label);
    base = labelSlug || [brand || "card", last4].filter(Boolean).join("-");
  } else if (template === "login") {
    base =
      vaultNameFromLabel(label) ||
      vaultNameFromLabel(hostSlugFromUrl(values.url)) ||
      vaultNameFromLabel(typeof values.username === "string" ? values.username : "");
    if (base !== "" && hasReservedSlugPrefix(base)) {
      base = `login-${base}`;
    }
  } else if (template === "contact") {
    base =
      vaultNameFromLabel(label) ||
      vaultNameFromLabel(typeof values.contact === "string" ? values.contact : "") ||
      vaultNameFromLabel(typeof values.email === "string" ? values.email : "");
  } else {
    base = vaultNameFromLabel(label);
  }
  const stem =
    (validVaultName(base) ? base : template).slice(0, MAX_NAME_BYTES - 5).replace(/-+$/, "") ||
    template;
  if (validVaultName(stem) && !existingNames.has(stem)) return stem;
  for (let i = 2; i < 1000; i += 1) {
    const candidate = `${stem}-${i}`;
    if (validVaultName(candidate) && !existingNames.has(candidate)) return candidate;
  }
  const fallback = `${template}-${Math.random().toString(36).slice(2, 6)}`;
  return validVaultName(fallback) ? fallback : `${template}-entry`;
}

/** Preview of the shell environment variable a single-value secret derives. */
export function envVariablePreview(name: string): string {
  return name.trim().toUpperCase().replace(/-/g, "_");
}

// One side of an entry's schema: the readable fields, or the write-only ones.
// A side with no fields is absent, so a caller never renders an empty form.
export function entrySchemaSide(entry: VaultEntry, secret: boolean): VaultSchema | null {
  const schema = vaultEntrySchema(entry);
  if (!schema) return null;
  const card = effectiveTemplate(entry) === "card";
  const fields = schema.fields.filter(
    (field) => isSecretField(field) === secret && (secret || !card || !isCardDerivedField(field)),
  );
  if (fields.length === 0) return null;
  const keys = new Set(fields.map((field) => field.key));
  return {
    type: "object",
    fields,
    required: schema.required.filter((key) => keys.has(key)),
  };
}

// Whether the entry takes a schema-shaped form at all. A record written before
// schemas holds one sealed value and no fields.
export function structuredEntry(entry: VaultEntry): boolean {
  return vaultEntrySchema(entry) !== null;
}
