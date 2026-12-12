// The Vault templates the browser renders before a write: which templates the
// add menu offers, the name rule a write must meet, and the readable or
// write-only half of one entry's schema. The built-in schema shapes themselves
// live in the shared Vault rules, because a Bot's panel reads the same titles.
// The Space validates every write: these shapes decide what a form offers, not
// what a save accepts.

import type { VaultEntry, VaultSchema, VaultTemplate } from "@/shared/api";
import { isSecretField, vaultEntrySchema } from "@/shared/lib/vault";

/** The templates the add menu offers, the everyday ones first. */
export const VAULT_TEMPLATES: VaultTemplate[] = [
  "login",
  "contact",
  "secret",
  "ssh",
  "database",
  "custom",
];

/** The templates a User starts from without opening the technical group. */
export const VAULT_EVERYDAY_TEMPLATES: VaultTemplate[] = ["login", "contact"];

/**
 * The group a listing files one entry under. Logins and contact details are
 * the everyday entries; every other template is a technical credential, which
 * keeps its own group instead of competing with them.
 */
export type VaultCategory = "all" | "login" | "contact" | "other";

/** The template a row acts as. A record written before templates holds a single
 * secret value, which the secret template now names. */
export function effectiveTemplate(entry: VaultEntry): VaultTemplate | null {
  if (entry.template != null) return entry.template;
  return entry.kind === "secret" ? "secret" : null;
}

/** The group one entry belongs to. */
export function vaultCategoryOf(entry: VaultEntry): Exclude<VaultCategory, "all"> {
  switch (effectiveTemplate(entry)) {
    case "login":
      return "login";
    case "contact":
      return "contact";
    default:
      return "other";
  }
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

// One side of an entry's schema: the readable fields, or the write-only ones.
// A side with no fields is absent, so a caller never renders an empty form.
export function entrySchemaSide(entry: VaultEntry, secret: boolean): VaultSchema | null {
  const schema = vaultEntrySchema(entry);
  if (!schema) return null;
  const fields = schema.fields.filter((field) => isSecretField(field) === secret);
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
