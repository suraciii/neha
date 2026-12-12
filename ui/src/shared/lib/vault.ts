// The Vault's small UI rules: what a schema prefills, what a filled form still
// owes, which saved entries a request may reuse, the fields a built-in template
// declares, and what a template or a saved value reads as in the reader's
// language. The Space owns validation; these only decide what the form and the
// listing show before a write.

import type {
  VaultBots,
  VaultEntry,
  VaultFieldSpec,
  VaultRequest,
  VaultSchema,
  VaultTemplate,
} from "@/shared/api";
import { t } from "@/shared/i18n";

// Whether two Bots choices allow the same Bots. The Space keeps a chosen list
// in the order it was given, so the two are compared as sets.
export function sameVaultBots(left: VaultBots, right: VaultBots): boolean {
  if (left === "all" || right === "all") return left === right;
  if (left.chosen.length !== right.chosen.length) return false;
  const known = new Set(right.chosen);
  return left.chosen.every((id) => known.has(id));
}

/** What the card sends when the User fills or grants an entry. */
export interface CredentialSubmission {
  // The legacy single value; present only when the request names no schema.
  value?: string;
  // The write-only fields, by schema key.
  secrets?: Record<string, string>;
  // The readable fields, by schema key.
  values?: Record<string, unknown>;
  // Whether the entry belongs to this Run alone rather than the Vault.
  ephemeral: boolean;
}

/** Whether a field's value is write-only. */
export function isSecretField(spec: VaultFieldSpec): boolean {
  return spec["x-secret"] === true;
}

/** Whether a field takes several lines, which the form opens in a textarea. */
export function isMultilineField(spec: VaultFieldSpec): boolean {
  return spec.type === "string" && spec.format === "multiline";
}

// The readable values one schema-shaped write records, by schema key. An
// untouched optional field is absent; a false switch and a zero stay because
// they are values.
export function vaultPublicValues(
  schema: VaultSchema,
  values: Record<string, unknown>,
): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const field of schema.fields) {
    if (isSecretField(field)) continue;
    const value = values[field.key];
    if (value === undefined || value === null) continue;
    if (typeof value === "string" && value === "") continue;
    out[field.key] = value;
  }
  return out;
}

// The write-only values one schema-shaped write records, by schema key. A
// field the User typed nothing into is absent rather than an empty secret.
export function vaultSecretValues(
  schema: VaultSchema,
  secrets: Record<string, string>,
): Record<string, string> {
  const out: Record<string, string> = {};
  for (const field of schema.fields) {
    if (!isSecretField(field)) continue;
    const value = secrets[field.key];
    if (typeof value === "string" && value !== "") out[field.key] = value;
  }
  return out;
}

function isBlank(value: unknown): boolean {
  if (value === undefined || value === null) return true;
  if (typeof value === "string") return value === "";
  return false;
}

function matchesType(spec: VaultFieldSpec, value: unknown): boolean {
  switch (spec.type) {
    case "string":
      return typeof value === "string";
    case "integer":
      return typeof value === "number" && Number.isInteger(value);
    case "number":
      return typeof value === "number" && Number.isFinite(value);
    case "boolean":
      return typeof value === "boolean";
  }
}

// The values a request's defaults prefills. A schema field's own default fills
// in when the request names none for it, so a built-in template's port starts
// at 22. Only readable fields take a default: a secret is never prefilled.
export function vaultDefaults(
  schema: VaultSchema | null | undefined,
  defaults: Record<string, unknown> | null | undefined,
): Record<string, unknown> {
  if (!schema) return {};
  const named = defaults ?? {};
  const values: Record<string, unknown> = {};
  for (const spec of schema.fields) {
    if (isSecretField(spec)) continue;
    const key = spec.key;
    const value = named[key] ?? spec.default;
    if (value === undefined || value === null) continue;
    if (!matchesType(spec, value)) continue;
    values[key] = value;
  }
  return values;
}

// What the User still owes: every required field, and at least one non-empty
// secret field. The messages are shown per field, so a first refusal names the
// field it is about.
export function vaultValidationErrors(
  schema: VaultSchema,
  values: Record<string, unknown>,
  secrets: Record<string, string>,
): Record<string, string> {
  const errors: Record<string, string> = {};
  const required = new Set(schema.required);
  const secretKeys: string[] = [];
  for (const spec of schema.fields) {
    const key = spec.key;
    if (isSecretField(spec)) {
      secretKeys.push(key);
      if (required.has(key) && isBlank(secrets[key])) errors[key] = t("vault.field.required");
      continue;
    }
    if (required.has(key) && isBlank(values[key])) errors[key] = t("vault.field.required");
  }
  // A Vault entry holds a credential, so it must carry at least one secret.
  // Name the first secret field so the error sits on a control.
  if (secretKeys.length > 0 && secretKeys.every((key) => isBlank(secrets[key]))) {
    const first = secretKeys[0];
    if (first !== undefined && errors[first] === undefined) {
      errors[first] = t("vault.field.secretRequired");
    }
  }
  return errors;
}

// The saved entries a request may reuse, best match first: the same name, then
// the same template, then the rest. An unreadable entry cannot answer anything,
// so it is not offered.
export function vaultReuseCandidates(entries: VaultEntry[], request: VaultRequest): VaultEntry[] {
  const rank = (entry: VaultEntry): number => {
    if (entry.name === request.name) return 0;
    if (request.template != null && entry.template === request.template) return 1;
    return 2;
  };
  return entries
    .filter((entry) => entry.readable !== false)
    .slice()
    .sort((left, right) => rank(left) - rank(right) || left.label.localeCompare(right.label));
}

/** The template's name in the reader's language, or null for a legacy entry. */
export function vaultTemplateLabel(template: string | null | undefined): string | null {
  switch (template) {
    case "secret":
      return t("vault.template.secret");
    case "ssh":
      return t("vault.template.ssh");
    case "login":
      return t("vault.template.login");
    case "contact":
      return t("vault.template.contact");
    case "database":
      return t("vault.template.database");
    case "custom":
      return t("vault.template.custom");
    default:
      return template ? t("vault.template.custom") : null;
  }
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

// One built-in template's fields, exactly as the Space declares them, in the
// reader's language. The custom template carries its own schema in the record.
export function vaultTemplateSchema(
  template: VaultTemplate | null | undefined,
): VaultSchema | null {
  switch (template) {
    case "secret":
      return {
        type: "object",
        fields: [
          secretField("value", t("vault.template.secret"), {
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
    case "contact":
      // Contact details are readable fields alone: a Bot fills a form from
      // them, and the entry holds no secret to deliver.
      return {
        type: "object",
        fields: [
          textField("contact", t("vault.contact.name")),
          textField("phone", t("vault.contact.phone")),
          textField("email", t("vault.contact.email")),
          textField("address", t("vault.contact.address")),
        ],
        required: ["contact"],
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
export function vaultEntrySchema(entry: VaultEntry): VaultSchema | null {
  if (entry.template !== null && entry.template !== "custom") {
    const builtIn = vaultTemplateSchema(entry.template);
    if (builtIn) return builtIn;
  }
  return entry.schema ?? null;
}

/** One readable field as a row shows it. */
export interface VaultShownValue {
  key: string;
  title: string;
  text: string;
}

// One value in the reader's words. A boolean reads as an answer rather than as
// the wire's word, and a number keeps the digits it was saved with.
export function vaultValueText(value: unknown): string {
  if (value === null || value === undefined) return "";
  if (typeof value === "boolean") {
    return value ? t("vault.value.true") : t("vault.value.false");
  }
  if (typeof value === "string") return value;
  if (typeof value === "number") return String(value);
  return JSON.stringify(value);
}

// The non-secret fields an entry holds, in the schema's declared order. A value
// the schema does not name is left out: only a shape the record declares is a
// field a reader should see.
export function vaultShownValues(entry: VaultEntry): VaultShownValue[] {
  const schema = vaultEntrySchema(entry);
  const values = entry.values ?? {};
  if (!schema) return [];
  const shown: VaultShownValue[] = [];
  for (const field of schema.fields) {
    if (isSecretField(field)) continue;
    if (!Object.hasOwn(values, field.key)) continue;
    const value = values[field.key];
    if (value === null || value === undefined) continue;
    shown.push({ key: field.key, title: field.title, text: vaultValueText(value) });
  }
  return shown;
}
