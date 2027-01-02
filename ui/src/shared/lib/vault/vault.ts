// The Vault's small UI rules: what a schema prefills, what a filled form still
// owes, which saved entries a request may reuse, the fields a built-in template
// declares, and what a template or a saved value reads as in the reader's
// language. The Space owns validation; these only decide what the form and the
// listing show before a write.

import type {
  Bot,
  Commands,
  Computer,
  VaultBots,
  VaultEntry,
  VaultFieldSpec,
  VaultRequest,
  VaultSchema,
  VaultSubmission,
  VaultSubmitResult,
  VaultTemplate,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { botDisplayName } from "@/shared/lib/computers";

// Identical names can refer to different Bots. The saved grant is always
// addressed by ID; a Bot absent from this roster isn't necessarily deleted.
export function vaultBotNames(
  bots: readonly Pick<Bot, "id" | "name" | "computer">[],
  computers: readonly Computer[] = [],
): ReadonlyMap<string, string> {
  return new Map(bots.map((bot) => [bot.id, botDisplayName(bot, bots, computers)]));
}

export function vaultBotsLabel(
  bots: VaultBots,
  names: ReadonlyMap<string, string>,
  format: "row" | "detail" = "row",
): string {
  if (bots === "all") return format === "row" ? t("vault.row.bots.all") : t("vault.field.bots.all");
  const ids = bots.chosen ?? [];
  if (!ids.length) return t("vault.row.bots.none");
  const shown = ids.flatMap((id) => names.get(id) ?? []);
  const missing = ids.length - shown.length;
  if (missing) shown.push(t("vault.row.bots.unavailable", { count: missing }));
  const list = shown.join(", ");
  return format === "row" ? t("vault.row.bots.chosen", { names: list }) : list;
}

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

// What a credential action answers the dialog: null/undefined when the command
// settled or the request expired, or the reader-facing failure message.
export type CredentialActionOutcome = Promise<string | null | void> | string | null | void;

// Sends one credential answer through the authoritative command: a legacy
// single value keeps `vault_submit`, and every other answer uses the scoped
// submission. The sheet and a Board Task Thread share this one write path.
export async function submitCredentialAnswer(
  commands: Commands,
  request: VaultRequest,
  submission: CredentialSubmission,
): Promise<VaultSubmitResult> {
  const legacy =
    submission.value !== undefined &&
    submission.secrets === undefined &&
    submission.values === undefined &&
    !submission.ephemeral;
  if (legacy) {
    return await commands.command("vault_submit", {
      request: request.request,
      value: submission.value ?? "",
    });
  }
  const input: VaultSubmission = {
    request: request.request,
    ephemeral: submission.ephemeral,
  };
  if (submission.value !== undefined) input.value = submission.value;
  if (submission.secrets !== undefined) input.secrets = submission.secrets;
  if (submission.values !== undefined) input.values = submission.values;
  return await commands.command("vault_submit_scoped", input);
}

/** Whether a field's value is write-only. */
export function isSecretField(spec: VaultFieldSpec): boolean {
  return spec["x-secret"] === true;
}

/** Whether a field takes several lines, which the form opens in a textarea. */
export function isMultilineField(spec: VaultFieldSpec): boolean {
  return spec.type === "string" && spec.format === "multiline";
}

/** Whether a field collects a one-time code: sealed to the Bot and Record, but
 * visible while the User types so they can verify digits and use OS OTP autofill. */
export function isOneTimeCodeField(spec: VaultFieldSpec): boolean {
  return spec.type === "string" && spec.format === "one_time_code";
}

/** Whether a field collects a payment card number: sealed write-only after
 * saving, shown plainly with digit grouping while the User types. */
export function isCardNumberField(spec: VaultFieldSpec): boolean {
  return spec.type === "string" && spec.format === "card_number";
}

/** Whether a field collects a long secret such as a government ID number:
 * sealed write-only after saving, shown plainly while the User types so the
 * digits can be checked. */
export function isPlainSecretField(spec: VaultFieldSpec): boolean {
  return spec.type === "string" && spec.format === "plain_secret";
}

/** Public card metadata fields derived by the Space from `card_number`. */
export const CARD_DERIVED_KEYS = new Set(["brand", "last4"]);

/** Billing address keys on the built-in `card` template. */
export const CARD_BILLING_KEYS = [
  "billing_street",
  "billing_city",
  "billing_postal",
  "billing_country",
] as const;

/** Whether a schema field is Space-derived card metadata rather than user input. */
export function isCardDerivedField(spec: VaultFieldSpec): boolean {
  return CARD_DERIVED_KEYS.has(spec.key);
}

const CARD_SCHEMA_KEYS = new Set([
  "card_number",
  "exp_month",
  "exp_year",
  "cvv",
  "cardholder_name",
  "billing_street",
  "billing_city",
  "billing_postal",
  "billing_country",
  "brand",
  "last4",
]);

/** Whether a schema represents the built-in payment card (full or partial side). */
export function isCardSchema(schema: VaultSchema | null | undefined): boolean {
  if (!schema || schema.fields.length === 0) return false;
  if (!schema.fields.every((field) => CARD_SCHEMA_KEYS.has(field.key))) return false;
  const byKey = new Map(schema.fields.map((field) => [field.key, field]));
  const hasSecretCard = byKey.get("card_number")?.format === "card_number" && byKey.has("cvv");
  const hasPublicCard =
    byKey.get("exp_month")?.type === "integer" && byKey.get("exp_year")?.type === "integer";
  return hasSecretCard || hasPublicCard;
}

/** Strips non-digit characters from a payment card number draft. */
export function normalizeCardDigits(raw: string): string {
  return raw.replace(/\D+/g, "");
}

/** Detects the payment card network from typed digits. */
export function detectCardBrand(raw: string): string | null {
  const digits = normalizeCardDigits(raw);
  if (digits.length === 0) return null;
  const prefix2 = Number.parseInt(digits.slice(0, 2), 10);
  const prefix3 = Number.parseInt(digits.slice(0, 3), 10);
  const prefix4 = Number.parseInt(digits.slice(0, 4), 10);
  if (digits.startsWith("4")) return "Visa";
  if (digits.length >= 2 && (prefix2 === 34 || prefix2 === 37)) return "American Express";
  if (
    (digits.length >= 2 && prefix2 >= 51 && prefix2 <= 55) ||
    (digits.length >= 4 && prefix4 >= 2221 && prefix4 <= 2720)
  ) {
    return "Mastercard";
  }
  if (digits.length >= 2 && prefix2 === 62) return "UnionPay";
  if (digits.length >= 4 && prefix4 >= 3528 && prefix4 <= 3589) return "JCB";
  if (
    (digits.length >= 4 && prefix4 === 6011) ||
    (digits.length >= 2 && prefix2 === 65) ||
    (digits.length >= 3 && prefix3 >= 644 && prefix3 <= 649)
  ) {
    return "Discover";
  }
  if (
    (digits.length >= 3 && prefix3 >= 300 && prefix3 <= 305) ||
    (digits.length >= 2 && (prefix2 === 36 || prefix2 === 38 || prefix2 === 39))
  ) {
    return "Diners Club";
  }
  return null;
}

/** Formats typed card digits into readable groups (4-6-5 for Amex, 4-4-4-4 otherwise). */
export function formatCardNumberInput(raw: string): string {
  const digits = normalizeCardDigits(raw).slice(0, 19);
  if (digits === "") return "";
  const isAmex = digits.startsWith("34") || digits.startsWith("37");
  if (isAmex) {
    const p1 = digits.slice(0, 4);
    const p2 = digits.slice(4, 10);
    const p3 = digits.slice(10, 15);
    return [p1, p2, p3].filter(Boolean).join(" ");
  }
  return digits.replace(/(\d{4})(?=\d)/g, "$1 ");
}

/** Returns whether a normalized digit string passes the Luhn check. */
export function isValidCardLuhn(raw: string): boolean {
  const digits = normalizeCardDigits(raw);
  if (digits.length < 12 || digits.length > 19) return false;
  let sum = 0;
  let dbl = false;
  for (let i = digits.length - 1; i >= 0; i -= 1) {
    let digit = digits.charCodeAt(i) - 48;
    if (dbl) {
      digit *= 2;
      if (digit > 9) digit -= 9;
    }
    sum += digit;
    dbl = !dbl;
  }
  return sum % 10 === 0;
}

/** Formats `exp_month` and `exp_year` as `MM/YY`. */
export function formatCardExpiry(month: unknown, year: unknown): string | null {
  if (typeof month !== "number" || typeof year !== "number") return null;
  if (!Number.isInteger(month) || !Number.isInteger(year) || month < 1 || month > 12) return null;
  return `${String(month).padStart(2, "0")}/${String(year % 100).padStart(2, "0")}`;
}

/** Formats an in-progress `MM / YY` text draft as the User types, pastes, or backspaces. */
export function formatCardExpiryInput(raw: string, previous = ""): string {
  const trimmed = raw.trim();
  // Handle pasted `MM/YYYY` or `MM / YYYY` cleanly.
  const fullYear = trimmed.match(/^(\d{1,2})\s*[/\-.\s]\s*(20\d{2})$/);
  if (fullYear?.[1] && fullYear[2]) {
    const mm = fullYear[1].padStart(2, "0");
    const yy = fullYear[2].slice(-2);
    return `${mm} / ${yy}`;
  }
  const deleting = previous !== "" && raw.length < previous.length;
  const digits = trimmed.replace(/\D+/g, "").slice(0, 4);
  if (digits.length === 0) return "";
  if (digits.length === 1) {
    return !deleting && Number(digits) > 1 ? `0${digits} / ` : digits;
  }
  if (digits.length === 2) {
    if (deleting) return digits;
    const month = Number(digits);
    return trimmed.endsWith("/") || (month >= 1 && month <= 12) ? `${digits} / ` : digits;
  }
  return `${digits.slice(0, 2)} / ${digits.slice(2)}`;
}

/** Parses `MM / YY` or `MM / YYYY` into numeric month and four-digit year. */
export function parseCardExpiryInput(raw: string): { month: number; year: number } | null {
  const match = raw.trim().match(/^(\d{1,2})\s*[/\-.\s]?\s*(\d{2}|\d{4})$/);
  if (!match?.[1] || !match[2]) return null;
  const month = Number.parseInt(match[1], 10);
  if (!Number.isInteger(month) || month < 1 || month > 12) return null;
  const yearRaw = Number.parseInt(match[2], 10);
  const year = match[2].length === 2 ? 2000 + yearRaw : yearRaw;
  if (!Number.isInteger(year) || year < 2000 || year > 2199) return null;
  return { month, year };
}

/** Returns whether a card's expiration month is before the current month. */
export function isCardExpired(
  values: Record<string, unknown> | null | undefined,
  now: Date = new Date(),
): boolean {
  if (!values) return false;
  const month = values.exp_month;
  const year = values.exp_year;
  if (typeof month !== "number" || typeof year !== "number") return false;
  const currentYear = now.getFullYear();
  const currentMonth = now.getMonth() + 1;
  return year < currentYear || (year === currentYear && month < currentMonth);
}

/** Default display title for a card when the User omits a nickname. */
export function cardDefaultLabel(brand: string | null | undefined, last4: string): string {
  const network = brand && brand.trim() !== "" ? brand.trim() : t("vault.card.field.card");
  return last4 ? t("vault.card.ending", { brand: network, last4 }) : network;
}

/** Concise one-line subtitle for a payment card row (`Visa · •••• 2452 · 08/28`). */
export function cardSummary(entry: VaultEntry): string {
  const values = entry.values ?? {};
  const brand =
    typeof values.brand === "string" && values.brand.trim() !== "" ? values.brand : null;
  const last4 =
    typeof values.last4 === "string" && values.last4.trim() !== "" ? values.last4 : null;
  const expiry = formatCardExpiry(values.exp_month, values.exp_year);
  const head =
    last4 !== null
      ? t("vault.card.masked", {
          brand: brand ?? t("vault.card.field.card"),
          last4,
        })
      : (brand ?? t("vault.template.card"));
  return expiry ? `${head} · ${expiry}` : head;
}

// The readable values one schema-shaped write records, by schema key. An
// untouched optional field is absent; a false switch and a zero stay because
// they are values. A replacing write also names the optional public fields the
// User cleared: the Space removes a key only when the patch carries null.
export function vaultPublicValues(
  schema: VaultSchema,
  values: Record<string, unknown>,
  options?: { clearFrom?: Record<string, unknown> },
): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  const clearFrom = options?.clearFrom;
  const required = new Set(schema.required);
  const card = isCardSchema(schema);
  for (const field of schema.fields) {
    if (isSecretField(field)) continue;
    if (card && isCardDerivedField(field)) continue;
    const value = values[field.key];
    if (isPublicBlank(value)) {
      if (
        clearFrom !== undefined &&
        !required.has(field.key) &&
        hasStoredValue(clearFrom[field.key])
      ) {
        out[field.key] = null;
      }
      continue;
    }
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

function isPublicBlank(value: unknown): boolean {
  if (value === undefined || value === null) return true;
  if (typeof value === "string") return value.trim() === "";
  return false;
}

function hasStoredValue(value: unknown): boolean {
  if (value === undefined || value === null) return false;
  if (typeof value === "string") return value.trim() !== "";
  return true;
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

// The values a request's defaults prefills. A replacing request may hand the
// replaced entry's readable values as a fallback, and a schema field's own
// default fills in when neither names it, so a built-in template's port starts
// at 22. Only readable fields take a default: a secret is never prefilled.
export function vaultDefaults(
  schema: VaultSchema | null | undefined,
  defaults: Record<string, unknown> | null | undefined,
  fallbackValues?: Record<string, unknown> | null,
): Record<string, unknown> {
  if (!schema) return {};
  const named = defaults ?? {};
  const fallback = fallbackValues ?? {};
  const values: Record<string, unknown> = {};
  const card = isCardSchema(schema);
  for (const spec of schema.fields) {
    if (isSecretField(spec)) continue;
    if (card && isCardDerivedField(spec)) continue;
    const key = spec.key;
    const value = named[key] ?? fallback[key] ?? spec.default;
    if (value === undefined || value === null) continue;
    if (!matchesType(spec, value)) continue;
    values[key] = value;
  }
  return values;
}

// Whether a schema-shaped form still owes a required field, or declares secret
// fields while none of them holds a value. The primary action stays disabled
// until this is false; format checks run on submit.
export function vaultHasMissingRequired(
  schema: VaultSchema,
  values: Record<string, unknown>,
  secrets: Record<string, string>,
): boolean {
  const required = new Set(schema.required);
  const secretKeys: string[] = [];
  for (const spec of schema.fields) {
    const key = spec.key;
    if (isSecretField(spec)) {
      secretKeys.push(key);
      if (required.has(key) && isBlank(secrets[key] ?? "")) return true;
      continue;
    }
    if (required.has(key) && isPublicBlank(values[key])) return true;
  }
  return secretKeys.length > 0 && secretKeys.every((key) => isBlank(secrets[key] ?? ""));
}

// What the User still owes: every required field, and at least one non-empty
// secret field. The messages are shown per field, so a first refusal names the
// field it is about.
export function vaultValidationErrors(
  schema: VaultSchema,
  values: Record<string, unknown>,
  secrets: Record<string, string>,
  options?: { allowExpired?: boolean },
): Record<string, string> {
  const errors: Record<string, string> = {};
  const required = new Set(schema.required);
  const secretKeys: string[] = [];
  for (const spec of schema.fields) {
    const key = spec.key;
    if (isSecretField(spec)) {
      secretKeys.push(key);
      const raw = secrets[key] ?? "";
      if (required.has(key) && isBlank(raw)) {
        errors[key] = t("vault.field.required");
      } else if (!isBlank(raw) && isCardNumberField(spec) && !isValidCardLuhn(raw)) {
        errors[key] = t("vault.card.error.number");
      } else if (
        !isBlank(raw) &&
        key === "cvv" &&
        isCardSchema(schema) &&
        !/^\d{3,4}$/.test(raw.trim())
      ) {
        errors[key] = t("vault.card.error.cvv");
      }
      continue;
    }
    if (required.has(key) && isPublicBlank(values[key])) errors[key] = t("vault.field.required");
  }
  if (
    schema.fields.some((spec) => spec.key === "exp_month") &&
    schema.fields.some((spec) => spec.key === "exp_year")
  ) {
    const month = values.exp_month;
    const year = values.exp_year;
    const validRange =
      typeof month === "number" &&
      Number.isInteger(month) &&
      month >= 1 &&
      month <= 12 &&
      typeof year === "number" &&
      Number.isInteger(year) &&
      year >= 2000 &&
      year <= 2199;
    if (
      !validRange ||
      (!options?.allowExpired && isCardExpired({ exp_month: month, exp_year: year }))
    ) {
      errors.exp_month = t("vault.card.error.expiry");
    }
  }
  // A form that declares secret fields needs at least one filled secret;
  // name the first secret field so the error sits on a control.
  if (secretKeys.length > 0 && secretKeys.every((key) => isBlank(secrets[key]))) {
    const first = secretKeys[0];
    if (first !== undefined && errors[first] === undefined) {
      errors[first] = t("vault.field.secretRequired");
    }
  }
  return errors;
}

const COMMON_TWO_LABEL_SUFFIXES = new Set([
  "co.uk",
  "org.uk",
  "gov.uk",
  "ac.uk",
  "co.jp",
  "ne.jp",
  "or.jp",
  "com.cn",
  "net.cn",
  "org.cn",
  "gov.cn",
  "com.au",
  "net.au",
  "org.au",
  "com.br",
  "com.hk",
  "com.tw",
  "com.sg",
  "co.kr",
  "co.in",
]);

function extractHost(values: Record<string, unknown> | null | undefined): string | null {
  if (!values) return null;
  for (const key of ["url", "host"]) {
    const raw = values[key];
    if (typeof raw !== "string") continue;
    const trimmed = raw.trim();
    if (trimmed === "") continue;
    try {
      const parsed = new URL(trimmed.includes("://") ? trimmed : `https://${trimmed}`);
      const host = parsed.hostname.toLowerCase().replace(/^www\./, "");
      if (host !== "") return host;
    } catch {
      const host = trimmed.toLowerCase().replace(/^www\./, "");
      if (host !== "") return host;
    }
  }
  return null;
}

function isIpLiteral(host: string): boolean {
  return host.includes(":") || /^\d+(?:\.\d+)*$/.test(host);
}

function registrableDomain(host: string): string | null {
  if (isIpLiteral(host)) return null;
  const parts = host.split(".").filter(Boolean);
  if (parts.length < 2) return null;
  const tailTwo = parts.slice(-2).join(".");
  if (COMMON_TWO_LABEL_SUFFIXES.has(tailTwo)) {
    return parts.length >= 3 ? parts.slice(-3).join(".") : null;
  }
  return tailTwo;
}

function hostsMatch(left: string | null, right: string | null): boolean {
  if (left === null || right === null) return false;
  if (left === right) return true;
  if (isIpLiteral(left) || isIpLiteral(right)) return false;
  const leftDomain = registrableDomain(left);
  const rightDomain = registrableDomain(right);
  return leftDomain !== null && leftDomain === rightDomain;
}

function isCompatibleEntry(entry: VaultEntry, request: VaultRequest): boolean {
  if (entry.readable === false) return false;
  if (request.replace != null && entry.entry === request.replace) return true;
  if (entry.name === request.name) return true;
  const requested = request.template ?? null;
  if (requested === null || requested === "secret") {
    return entry.template == null || entry.template === "secret";
  }
  return entry.template === requested;
}

function reuseRank(entry: VaultEntry, request: VaultRequest, requestHost: string | null): number {
  if (entry.name === request.name || (request.replace != null && entry.entry === request.replace)) {
    return 0;
  }
  if (request.template === "card") {
    return isCardExpired(entry.values) ? 2 : 1;
  }
  if (hostsMatch(extractHost(entry.values), requestHost)) return 1;
  return 2;
}

function entryAllowsBot(entry: VaultEntry, bot: string): boolean {
  if (entry.bots === "all") return true;
  return entry.bots.chosen.includes(bot);
}

// The saved entries a request may reuse, compatible entries only, best match
// first: exact name match, then matching site/host, then matching template.
// One-off requests (`ephemeral_only`) and unreadable entries never reuse.
// A request that names a site keeps only same-name or same-domain matches; a
// replacing request drops the entry it replaces when the asking Bot already
// has access to it.
export function vaultReuseCandidates(entries: VaultEntry[], request: VaultRequest): VaultEntry[] {
  if (request.ephemeral_only === true) return [];
  const replaced =
    request.replace == null
      ? null
      : (entries.find((entry) => entry.entry === request.replace) ?? null);
  const requestHost =
    extractHost(request.defaults) ??
    (request.replace != null ? extractHost(replaced?.values) : null);
  return entries
    .filter((entry) => isCompatibleEntry(entry, request))
    .filter(
      (entry) =>
        !(
          request.replace != null &&
          entry.entry === request.replace &&
          entryAllowsBot(entry, request.bot)
        ),
    )
    .filter((entry) => requestHost === null || reuseRank(entry, request, requestHost) <= 1)
    .slice()
    .sort(
      (left, right) =>
        reuseRank(left, request, requestHost) - reuseRank(right, request, requestHost) ||
        left.label.localeCompare(right.label),
    );
}

// Whether the best reuse candidate is a strong match (exact name or matching
// site/host) so the dialog opens directly on Reuse. A replacing request still
// opens on Update so the User does not accidentally re-grant a stale secret.
export function hasStrongReuseMatch(entries: VaultEntry[], request: VaultRequest): boolean {
  if (request.ephemeral_only === true || request.replace != null) return false;
  const requestHost = extractHost(request.defaults);
  return entries.some(
    (entry) => isCompatibleEntry(entry, request) && reuseRank(entry, request, requestHost) <= 1,
  );
}

// An address as a reader may see it: the user information and the fragment
// never reach the page (the first is a secret and the second may carry a
// token). An address that does not parse names no host at all.
function safeAddress(raw: string): { url: string | null; host: string | null } {
  const trimmed = raw.trim();
  if (trimmed === "") return { url: null, host: null };
  let parsed: URL;
  try {
    parsed = new URL(trimmed.includes("://") ? trimmed : `https://${trimmed}`);
  } catch {
    return { url: null, host: null };
  }
  if (parsed.hostname === "") return { url: null, host: null };
  if (parsed.username === "" && parsed.password === "" && parsed.hash === "") {
    return { url: trimmed, host: parsed.hostname };
  }
  parsed.username = "";
  parsed.password = "";
  parsed.hash = "";
  return { url: parsed.href, host: parsed.hostname };
}

/** The site a credential request names, for the reader deciding whether to
 *  answer it. Matching saved entries stays in `extractHost` above, which reads
 *  a host only to compare it; this one reads it to show it. */
export interface VaultRequestTarget {
  // The host the Bot means to reach: the address's hostname when the request
  // carries an address, otherwise a bare host field as the request gave it.
  host: string;
  // The full address as the request gave it, for the reader who wants to check
  // where it leads. Null when the request names only a host.
  url: string | null;
  // The host field's own value when it names a different site than the
  // address, so the reader can see both names.
  declaredHost?: string;
}

export function vaultRequestTarget(
  request: Pick<VaultRequest, "schema" | "template" | "defaults">,
): VaultRequestTarget | null {
  // Only a field the schema declares readable can name the site: a value the
  // request wrote under `url` or `host` as a secret never reaches the page.
  const values = vaultDefaults(vaultRequestSchema(request), request.defaults);
  const bare = typeof values.host === "string" ? values.host.trim() : "";
  // A host field stays as the request gave it, unless it carries a scheme or
  // user information: then only its hostname is shown, like an address.
  const hostField = bare !== "" && /@|:\/\//.test(bare) ? (safeAddress(bare).host ?? "") : bare;
  const address = typeof values.url === "string" ? safeAddress(values.url) : null;
  const urlHost = address?.host ?? null;
  // The address names the site when both fields exist, as it does for matching
  // saved entries in `extractHost`.
  const host = urlHost ?? (hostField !== "" ? hostField : null);
  if (host === null) return null;
  // A bare host field may carry a port while the address parses to a hostname,
  // so compare normalized hostnames: only a genuinely different site is a
  // conflict.
  const hostFieldHostname = hostField === "" ? null : safeAddress(hostField).host;
  const mismatch =
    urlHost !== null &&
    hostField !== "" &&
    (hostFieldHostname === null || hostFieldHostname.toLowerCase() !== urlHost.toLowerCase());
  const target: VaultRequestTarget = { host, url: address?.url ?? null };
  if (mismatch) target.declaredHost = hostField;
  return target;
}

// Short readable preview shown under a saved entry's label in the reuse picker
// (e.g. username and site for a login) without surfacing internal slugs first.
export function vaultEntryPreview(entry: VaultEntry): string | null {
  if (entry.template === "card") return cardSummary(entry);
  const values = entry.values ?? {};
  const host = extractHost(values);
  const username =
    typeof values.username === "string" && values.username.trim() !== ""
      ? values.username.trim()
      : null;
  const email =
    typeof values.email === "string" && values.email.trim() !== "" ? values.email.trim() : null;
  const phone =
    typeof values.phone === "string" && values.phone.trim() !== "" ? values.phone.trim() : null;
  const parts = [username ?? email ?? phone, host].filter((part): part is string => part !== null);
  return parts.length > 0 ? parts.join(" · ") : null;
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
    case "card":
      return t("vault.template.card");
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
    case "card":
      return {
        type: "object",
        fields: [
          secretField("card_number", t("vault.card.number"), { format: "card_number" }),
          {
            key: "exp_month",
            title: t("vault.card.expiry"),
            type: "integer",
            format: null,
          },
          {
            key: "exp_year",
            title: t("vault.card.expiry"),
            type: "integer",
            format: null,
          },
          secretField("cvv", t("vault.card.cvv")),
          textField("cardholder_name", t("vault.card.holder")),
          textField("billing_street", t("vault.card.billingStreet")),
          textField("billing_city", t("vault.card.billingCity")),
          textField("billing_postal", t("vault.card.billingPostal")),
          textField("billing_country", t("vault.card.billingCountry")),
          textField("brand", t("vault.card.field.card")),
          textField("last4", t("vault.card.field.card")),
        ],
        required: ["card_number", "exp_month", "exp_year"],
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

// The schema the page shows for one request or entry. A built-in template's
// shape is the template's own, read in the reader's language; a custom record
// carries the schema declared on it; a record written before schemas holds
// neither and shows its legacy single value instead.
export function vaultRequestSchema(
  request: Pick<VaultRequest, "schema" | "template">,
): VaultSchema | null {
  if (request.template != null && request.template !== "custom") {
    const builtIn = vaultTemplateSchema(request.template);
    if (builtIn) return builtIn;
  }
  return request.schema ?? null;
}

// The schema the secure-form dialog renders. A login opens with the account
// fields first and the site address last, while every other template keeps
// the request's own order and field titles.
export function credentialDialogSchema(
  request: Pick<VaultRequest, "schema" | "template">,
): VaultSchema | null {
  const schema = vaultRequestSchema(request);
  if (!schema || request.template !== "login") return schema;
  const order = new Map([
    ["username", 0],
    ["password", 1],
    ["url", 2],
  ]);
  const fields = schema.fields
    .map((field, index) => ({
      field,
      index,
      rank: order.get(field.key) ?? Number.POSITIVE_INFINITY,
    }))
    .sort((left, right) => left.rank - right.rank || left.index - right.index)
    .map(({ field }) => field);
  return { ...schema, fields };
}

export function vaultEntrySchema(entry: VaultEntry): VaultSchema | null {
  return vaultRequestSchema(entry);
}

// One saved field a controlled screen can blind fill: the Space injects only
// single-line strings and numbers, so a login entry offers the fields of its
// schema that hold one. The picker names the field; the value never leaves the
// Space.
export interface VaultFillField {
  key: string;
  title: string;
}

/** The fields of a login, payment card, contact, or custom entry a controlled screen can fill. */
export function vaultFillFields(entry: VaultEntry): VaultFillField[] {
  if (entry.template === "card") {
    const values = entry.values ?? {};
    const fields: VaultFillField[] = [{ key: "card_number", title: t("vault.card.number") }];
    if (formatCardExpiry(values.exp_month, values.exp_year) !== null) {
      fields.push({ key: "expiry", title: t("vault.card.expiry") });
    }
    fields.push({ key: "cvv", title: t("vault.card.cvv") });
    if (typeof values.cardholder_name === "string" && values.cardholder_name.trim() !== "") {
      fields.push({ key: "cardholder_name", title: t("vault.card.holder") });
    }
    if (typeof values.billing_street === "string" && values.billing_street.trim() !== "") {
      fields.push({ key: "billing_street", title: t("vault.card.billingStreet") });
    }
    return fields;
  }
  if (entry.template === "contact") {
    const schema = vaultEntrySchema(entry);
    const values = entry.values ?? {};
    if (!schema) return [];
    return schema.fields
      .filter((field) => {
        const value = values[field.key];
        return typeof value === "string" && value.trim() !== "";
      })
      .map((field) => ({ key: field.key, title: field.title }));
  }
  if (entry.template === "custom") {
    const schema = vaultEntrySchema(entry);
    if (!schema) return [];
    const values = entry.values ?? {};
    return schema.fields
      .filter((field) => {
        if (!isScreenFillableField(field)) return false;
        if (isSecretField(field)) return true;
        const value = values[field.key];
        if (field.type === "string") return typeof value === "string" && value.trim() !== "";
        return typeof value === "number" && Number.isFinite(value);
      })
      .map((field) => ({ key: field.key, title: field.title }));
  }
  if (entry.template !== "login") return [];
  const schema = vaultEntrySchema(entry);
  if (!schema) return [];
  return schema.fields
    .filter(isScreenFillableField)
    .map((field) => ({ key: field.key, title: field.title }))
    .sort((left, right) => fillFieldOrder(left) - fillFieldOrder(right));
}

// The Space injects only single-line strings and numbers into a controlled
// screen: multiline strings and booleans are refused.
function isScreenFillableField(field: VaultFieldSpec): boolean {
  return (
    (field.type === "string" && !isMultilineField(field)) ||
    field.type === "number" ||
    field.type === "integer"
  );
}

// The order a picker offers the common sign-in fields: the username first, the
// password next, then any other single-line field, with the address last.
function fillFieldOrder(field: VaultFillField): number {
  if (field.key === "username") return 0;
  if (field.key === "password") return 1;
  if (field.key === "url") return 3;
  return 2;
}

/** The saved entries that have at least one field a screen can fill. */
export function vaultFillEntries(entries: readonly VaultEntry[] | undefined): VaultEntry[] {
  if (!entries || entries.length === 0) return [];
  return entries.filter((entry) => entry.readable !== false && vaultFillFields(entry).length > 0);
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
  if (entry.template === "card") {
    const shown: VaultShownValue[] = [];
    const brand =
      typeof values.brand === "string" && values.brand.trim() !== "" ? values.brand.trim() : null;
    const last4 =
      typeof values.last4 === "string" && values.last4.trim() !== "" ? values.last4.trim() : null;
    if (last4 !== null) {
      shown.push({
        key: "card",
        title: t("vault.card.field.card"),
        text: t("vault.card.masked", {
          brand: brand ?? t("vault.card.field.card"),
          last4,
        }),
      });
    }
    const expiry = formatCardExpiry(values.exp_month, values.exp_year);
    if (expiry !== null) {
      shown.push({ key: "expiry", title: t("vault.card.expiry"), text: expiry });
    }
    if (typeof values.cardholder_name === "string" && values.cardholder_name.trim() !== "") {
      shown.push({
        key: "cardholder_name",
        title: t("vault.card.holder"),
        text: values.cardholder_name.trim(),
      });
    }
    const addressParts = CARD_BILLING_KEYS.map((key) => values[key])
      .filter((value): value is string => typeof value === "string" && value.trim() !== "")
      .map((value) => value.trim());
    if (addressParts.length > 0) {
      shown.push({
        key: "billing_address",
        title: t("vault.card.billingStreet"),
        text: addressParts.join(", "),
      });
    }
    return shown;
  }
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
