// The Vault templates the browser renders before a write. A built-in template
// names itself on the wire, and the Space owns the schema that validates the
// entry; a form still has to show the fields, so this module mirrors the four
// built-ins in the reader's language. The Space validates every write: these
// shapes decide what a form offers, not what a save accepts.

import type { VaultEntry, VaultFieldSpec, VaultSchema, VaultTemplate } from "@/shared/api";
import { t } from "@/shared/i18n";
import { isSecretField } from "@/shared/lib/vault";

/** The templates the User can start from, in the order the picker shows them. */
export const VAULT_TEMPLATES: VaultTemplate[] = ["secret", "ssh", "login", "database", "custom"];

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

function textField(
  key: string,
  title: string,
  extra: Partial<VaultFieldSpec> = {},
): VaultFieldSpec {
  return { key, title, type: "string", format: null, ...extra };
}

function secretField(
  key: string,
  title: string,
  extra: Partial<VaultFieldSpec> = {},
): VaultFieldSpec {
  return { key, title, type: "string", format: null, "x-secret": true, ...extra };
}

// One built-in template's fields, exactly as the Space declares them. The
// custom template carries its schema in the create form instead.
export function vaultTemplateSchema(
  template: VaultTemplate | null | undefined,
): VaultSchema | null {
  switch (template) {
    case "secret":
      return {
        type: "object",
        fields: [
          secretField("value", t("vault.field.value"), {
            description: t("vault.hint.apiKey"),
          }),
        ],
        required: ["value"],
      };
    case "ssh":
      return {
        type: "object",
        fields: [
          textField("host", t("vault.field.host")),
          {
            key: "port",
            title: t("vault.field.port"),
            type: "integer",
            format: null,
            default: 22,
            description: t("vault.hint.port"),
          },
          textField("username", t("vault.field.username")),
          secretField("private_key", t("vault.field.privateKey"), {
            format: "multiline",
            description: t("vault.hint.privateKey"),
          }),
          secretField("passphrase", t("vault.field.passphrase")),
          secretField("password", t("vault.field.password")),
        ],
        required: ["host", "username"],
      };
    case "login":
      return {
        type: "object",
        fields: [
          textField("url", t("vault.field.site"), { format: "uri" }),
          textField("username", t("vault.field.username")),
          secretField("password", t("vault.field.password")),
        ],
        required: ["url", "username", "password"],
      };
    case "database":
      return {
        type: "object",
        fields: [
          {
            ...textField("engine", t("vault.field.engine")),
            enum: ["postgres", "mysql", "redis", "mongodb", "sqlite"],
          },
          textField("host", t("vault.field.host")),
          {
            key: "port",
            title: t("vault.field.port"),
            type: "integer",
            format: null,
          },
          textField("database", t("vault.field.database")),
          textField("username", t("vault.field.username")),
          secretField("password", t("vault.field.password")),
        ],
        required: ["host", "password"],
      };
    default:
      return null;
  }
}

// The schema the page shows for one entry. A built-in template's shape is the
// template's own, read in the reader's language; a custom entry carries the
// schema the User declared; a record written before schemas holds neither and
// shows its legacy single value instead.
export function entrySchema(entry: VaultEntry): VaultSchema | null {
  if (entry.template !== null && entry.template !== "custom") {
    const builtIn = vaultTemplateSchema(entry.template);
    if (builtIn) return builtIn;
  }
  return entry.schema ?? null;
}

// One side of an entry's schema: the readable fields, or the write-only ones.
// A side with no fields is absent, so a caller never renders an empty form.
export function entrySchemaSide(entry: VaultEntry, secret: boolean): VaultSchema | null {
  const schema = entrySchema(entry);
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
  return entrySchema(entry) !== null;
}
