// The custom Vault schema builder's rules. The Space owns schema validation;
// this module checks the same shape before a save so the form can point at the
// row to fix instead of failing after the write.

import type { VaultFieldSpec, VaultFieldType, VaultSchema } from "@/shared/api";
import { t } from "@/shared/i18n";

/** The most fields a Vault schema declares. */
export const MAX_CUSTOM_FIELDS = 12;
/** The longest field key the Space accepts, in UTF-8 bytes. */
const MAX_FIELD_KEY_BYTES = 32;
/** The longest field title the Space accepts, in UTF-8 bytes. */
const MAX_FIELD_TITLE_BYTES = 80;
/** The most choices an enum field declares. */
const MAX_CHOICES = 20;
/** The longest choice an enum field declares, in UTF-8 bytes. */
const MAX_CHOICE_BYTES = 64;
/** The Space's field-key rule. */
const FIELD_KEY = /^[a-z][a-z0-9_]*$/;

/** One row of the create form's custom field builder. */
export interface CustomFieldRow {
  // The row's own identity, so a value typed before a key settles stays with
  // the row when the key changes or rows above it are removed.
  id: number;
  key: string;
  title: string;
  type: VaultFieldType;
  required: boolean;
  secret: boolean;
  multiline: boolean;
  // The enum choices, comma-separated as the User types them.
  choices: string;
  // The default value as the User types it; parsed by the field's type.
  defaultValue: string;
}

export function newCustomField(id: number): CustomFieldRow {
  return {
    id,
    key: "",
    title: "",
    type: "string",
    required: false,
    secret: false,
    multiline: false,
    choices: "",
    defaultValue: "",
  };
}

export const CUSTOM_FIELD_TYPES: VaultFieldType[] = ["string", "integer", "number", "boolean"];

/** The choices a row declares, cleaned of empty entries. */
export function customChoices(row: CustomFieldRow): string[] {
  return row.choices
    .split(",")
    .map((choice) => choice.trim())
    .filter((choice) => choice !== "");
}

// The parsed default one row declares, or an error when it does not read as
// the field's type. A secret field never carries a default.
function customDefault(row: CustomFieldRow): { value?: unknown; error: string | null } {
  if (row.secret) return { error: null };
  const raw = row.defaultValue.trim();
  if (raw === "") return { error: null };
  switch (row.type) {
    case "boolean": {
      if (raw === "true") return { value: true, error: null };
      if (raw === "false") return { value: false, error: null };
      return { error: t("vault.custom.error.default") };
    }
    case "integer": {
      if (!/^-?\d+$/.test(raw)) return { error: t("vault.custom.error.default") };
      return { value: Number(raw), error: null };
    }
    case "number": {
      const parsed = Number(raw);
      if (raw === "" || !Number.isFinite(parsed)) {
        return { error: t("vault.custom.error.default") };
      }
      return { value: parsed, error: null };
    }
    case "string": {
      const choices = customChoices(row);
      if (choices.length > 0 && !choices.includes(raw)) {
        return { error: t("vault.custom.error.default") };
      }
      return { value: raw, error: null };
    }
  }
}

// One field spec from one row. Only call this for a row the check accepted: it
// trusts the key, title, and choices.
function customSpec(row: CustomFieldRow): VaultFieldSpec {
  const spec: VaultFieldSpec = {
    key: row.key.trim(),
    title: row.title.trim(),
    type: row.type,
  };
  if (row.secret) {
    spec["x-secret"] = true;
    if (row.multiline) spec.format = "multiline";
  }
  const choices = customChoices(row);
  if (!row.secret && row.type === "string" && choices.length > 0) spec.enum = choices;
  const parsed = customDefault(row);
  if (parsed.value !== undefined) spec.default = parsed.value;
  return spec;
}

// The schema the values form renders while the User is still editing the rows.
// A row the check would refuse is left out, so the form never shows a field the
// save cannot carry.
export function customSchemaDraft(rows: CustomFieldRow[]): VaultSchema | null {
  const seen = new Set<string>();
  const fields: VaultFieldSpec[] = [];
  const required: string[] = [];
  for (const row of rows) {
    const key = row.key.trim();
    if (!FIELD_KEY.test(key) || seen.has(key)) continue;
    seen.add(key);
    const title = row.title.trim();
    fields.push(customSpec({ ...row, key, title: title === "" ? key : title }));
    // The live preview marks the required fields before the save has a schema.
    if (row.required) required.push(key);
  }
  if (fields.length === 0) return null;
  return { type: "object", fields, required };
}

export interface CustomFieldCheck {
  // The message one row shows, by row id.
  errors: Record<number, string>;
  // A problem with the field set as a whole, such as no secret field.
  problem: string | null;
  // The checked schema, when every row passed.
  schema: VaultSchema | null;
}

// Checks the whole set of rows: count, each row's key and title, duplicate
// keys, the secret and multi-line rules, enum choices, and defaults.
export function checkCustomFields(rows: CustomFieldRow[]): CustomFieldCheck {
  const errors: Record<number, string> = {};
  const keys = new Set<string>();
  let problem: string | null = null;
  if (rows.length < 1 || rows.length > MAX_CUSTOM_FIELDS) {
    problem = t("vault.custom.problem.count", { max: MAX_CUSTOM_FIELDS });
  }
  let secretCount = 0;
  for (const row of rows) {
    const key = row.key.trim();
    const title = row.title.trim();
    if (!FIELD_KEY.test(key) || new TextEncoder().encode(key).length > MAX_FIELD_KEY_BYTES) {
      errors[row.id] = t("vault.custom.error.key");
    } else if (keys.has(key)) {
      errors[row.id] = t("vault.custom.error.duplicate");
    } else {
      keys.add(key);
    }
    if (title === "" || new TextEncoder().encode(title).length > MAX_FIELD_TITLE_BYTES) {
      errors[row.id] = errors[row.id] ?? t("vault.custom.error.title");
    }
    if (row.secret) {
      secretCount += 1;
      if (row.type !== "string") {
        errors[row.id] = errors[row.id] ?? t("vault.custom.error.secretType");
      }
    } else if (row.multiline) {
      errors[row.id] = errors[row.id] ?? t("vault.custom.error.multiline");
    }
    if (!row.secret && row.type === "string") {
      const choices = customChoices(row);
      if (choices.length > 0) {
        const distinct = new Set(choices);
        const tooLong = choices.some(
          (choice) => choice === "" || new TextEncoder().encode(choice).length > MAX_CHOICE_BYTES,
        );
        if (
          choices.length < 2 ||
          choices.length > MAX_CHOICES ||
          distinct.size !== choices.length ||
          tooLong
        ) {
          errors[row.id] = errors[row.id] ?? t("vault.custom.error.choices");
        }
      }
    }
    const parsed = customDefault(row);
    if (parsed.error !== null) errors[row.id] = errors[row.id] ?? parsed.error;
  }
  if (secretCount === 0 && problem === null) problem = t("vault.custom.problem.secret");
  const invalid = Object.keys(errors).length > 0;
  const schema = invalid || problem !== null ? null : customSchema(rows);
  return { errors, problem, schema };
}

// The checked schema of rows the check accepted. Required names every row the
// User marked required, so it can only name a declared field.
export function customSchema(rows: CustomFieldRow[]): VaultSchema {
  return {
    type: "object",
    fields: rows.map(customSpec),
    required: rows.filter((row) => row.required).map((row) => row.key.trim()),
  };
}
