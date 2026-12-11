// The Vault's small UI rules: what a schema prefills, what a filled form still
// owes, which saved entries a request may reuse, and what a template is called
// in the reader's language. The Space owns validation; these only decide what
// the form shows before a write.

import type {
  VaultBots,
  VaultEntry,
  VaultFieldSpec,
  VaultRequest,
  VaultSchema,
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

// The values a request's defaults prefills. Only readable fields take a
// default: a secret is never prefilled from the wire.
export function vaultDefaults(
  schema: VaultSchema | null | undefined,
  defaults: Record<string, unknown> | null | undefined,
): Record<string, unknown> {
  if (!schema || !defaults) return {};
  const values: Record<string, unknown> = {};
  for (const spec of schema.fields) {
    if (isSecretField(spec)) continue;
    const key = spec.key;
    const value = defaults[key];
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
    case "database":
      return t("vault.template.database");
    case "custom":
      return t("vault.template.custom");
    default:
      return template ? t("vault.template.custom") : null;
  }
}
