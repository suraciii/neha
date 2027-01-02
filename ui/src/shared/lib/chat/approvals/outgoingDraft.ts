// The editable outgoing draft values: their reader-facing limits, the copy
// they freeze into, and the guarded parsers for event and card shapes.

import type {
  OutgoingDraft,
  OutgoingDraftBinding,
  OutgoingDraftKind,
  OutgoingDraftValues,
} from "@/shared/api";
import type { Locale, MessageKey } from "@/shared/i18n";
import { t } from "@/shared/i18n";

export const OUTGOING_DRAFT_TO_BYTES = 254;
export const OUTGOING_DRAFT_SUBJECT_BYTES = 998;
export const OUTGOING_DRAFT_BODY_BYTES = 16_000;

export type OutgoingDraftFieldError =
  | "to_required"
  | "to_single_line"
  | "to_too_long"
  | "to_invalid_email"
  | "subject_single_line"
  | "subject_too_long"
  | "body_too_long"
  | "email_needs_content"
  | "body_required";

export interface OutgoingDraftValidation {
  to: OutgoingDraftFieldError | null;
  subject: OutgoingDraftFieldError | null;
  body: OutgoingDraftFieldError | null;
  valid: boolean;
}

export interface OutgoingDraftValidationOptions {
  /** Whether the recipient field must be non-empty. Defaults to true. */
  requireTo?: boolean;
}

export const OUTGOING_DRAFT_ERROR_KEYS: Record<OutgoingDraftFieldError, MessageKey> = {
  to_required: "outgoingDraft.error.toRequired",
  to_single_line: "outgoingDraft.error.toSingleLine",
  to_too_long: "outgoingDraft.error.toTooLong",
  to_invalid_email: "outgoingDraft.error.toInvalidEmail",
  subject_single_line: "outgoingDraft.error.subjectSingleLine",
  subject_too_long: "outgoingDraft.error.subjectTooLong",
  body_too_long: "outgoingDraft.error.bodyTooLong",
  email_needs_content: "outgoingDraft.error.emailNeedsContent",
  body_required: "outgoingDraft.error.bodyRequired",
};

const KIND_NAMES: ReadonlySet<string> = new Set(["email", "message", "post"]);

const encoder = new TextEncoder();

export function utf8ByteLength(value: string): number {
  return encoder.encode(value).length;
}

function hasControlOrLineBreak(value: string): boolean {
  for (const character of value) {
    const codePoint = character.codePointAt(0) ?? 0;
    if (
      codePoint <= 0x1f ||
      (codePoint >= 0x7f && codePoint <= 0x9f) ||
      character === "\r" ||
      character === "\n"
    ) {
      return true;
    }
  }
  return false;
}

function isWhitespace(character: string): boolean {
  return /\s/u.test(character);
}

// Mirrors the Space's bare-address check: comma-separated addresses, each with
// one local part and a dotted domain, trimmed around the comma.
function validEmailTarget(value: string): boolean {
  let any = false;
  for (const part of value.split(",")) {
    const address = part.trim();
    if (address === "" || utf8ByteLength(address) > OUTGOING_DRAFT_TO_BYTES) return false;
    const at = address.indexOf("@");
    if (at <= 0) return false;
    const local = address.slice(0, at);
    const domain = address.slice(at + 1);
    if (
      local === "" ||
      domain === "" ||
      domain.includes("@") ||
      !domain.includes(".") ||
      domain.startsWith(".") ||
      domain.endsWith(".")
    ) {
      return false;
    }
    for (const character of address) {
      if (isWhitespace(character) || hasControlOrLineBreak(character)) return false;
    }
    any = true;
  }
  return any;
}

// The same rules the Space enforces before it accepts an edited draft.
export function validateOutgoingDraft(
  values: OutgoingDraftValues,
  kind: OutgoingDraftKind,
  options: OutgoingDraftValidationOptions = {},
): OutgoingDraftValidation {
  let to: OutgoingDraftFieldError | null = null;
  let subject: OutgoingDraftFieldError | null = null;
  let body: OutgoingDraftFieldError | null = null;

  const requireTo = options.requireTo ?? true;
  const toOptional = kind === "post" && !requireTo;
  if (values.to.trim() === "") {
    if (!toOptional) to = "to_required";
  } else if (utf8ByteLength(values.to) > OUTGOING_DRAFT_TO_BYTES) {
    to = "to_too_long";
  } else if (hasControlOrLineBreak(values.to)) {
    to = "to_single_line";
  } else if (kind === "email" && !validEmailTarget(values.to.trim())) {
    to = "to_invalid_email";
  }

  if (values.subject !== undefined) {
    if (utf8ByteLength(values.subject) > OUTGOING_DRAFT_SUBJECT_BYTES) subject = "subject_too_long";
    else if (hasControlOrLineBreak(values.subject)) subject = "subject_single_line";
  }

  if (utf8ByteLength(values.body) > OUTGOING_DRAFT_BODY_BYTES) body = "body_too_long";
  const subjectPresent = values.subject !== undefined && values.subject.trim() !== "";
  const bodyPresent = values.body.trim() !== "";
  if (kind === "email") {
    if (!subjectPresent && !bodyPresent && body === null) body = "email_needs_content";
  } else if (!bodyPresent && body === null) {
    body = "body_required";
  }

  return {
    to,
    subject,
    body,
    valid: to === null && subject === null && body === null,
  };
}

// The wire form an edit sends back: a blank subject is omitted so a skill
// script never receives an empty `--subject` pair.
export function normalizeOutgoingDraftValues(values: OutgoingDraftValues): OutgoingDraftValues {
  const subject = values.subject;
  return {
    to: values.to,
    body: values.body,
    ...(subject !== undefined && subject.trim() !== "" ? { subject } : {}),
  };
}

/** Whether the draft's declaration actually maps one canonical field. */
export function outgoingDraftMapsField(
  binding: OutgoingDraftBinding,
  field: "to" | "subject" | "body",
): boolean {
  return Object.hasOwn(binding.flags ?? {}, field) || Object.hasOwn(binding.keys ?? {}, field);
}

// Plain text a copy control writes: the recipient, optional subject, and body.
export function outgoingDraftCopyText(values: OutgoingDraftValues, language?: Locale): string {
  const lines: string[] = [];
  if (values.to.trim() !== "") {
    lines.push(`${t("outgoingDraft.to", undefined, language)}: ${values.to}`);
  }
  if (values.subject !== undefined && values.subject.trim() !== "") {
    lines.push(`${t("outgoingDraft.subject", undefined, language)}: ${values.subject}`);
  }
  if (lines.length > 0) lines.push("");
  lines.push(values.body);
  return lines.join("\n");
}

const KNOWN_SOURCE_KEYS: Record<string, MessageKey> = {
  email: "plugin.name.email",
};

const KNOWN_SOURCE_NAMES: Record<string, string> = {
  fastmail: "Fastmail",
  gmail: "Gmail",
};

function own<T>(table: Record<string, T>, key: string): T | undefined {
  return Object.hasOwn(table, key) ? table[key] : undefined;
}

// The service name a draft header shows: a known package name localized for
// the reader, or the provider's own source text unchanged.
export function outgoingDraftSourceLabel(source: string, language?: Locale): string {
  const normalized = source.trim().toLowerCase();
  const key = own(KNOWN_SOURCE_KEYS, normalized);
  if (key !== undefined) return t(key, undefined, language);
  return own(KNOWN_SOURCE_NAMES, normalized) ?? source;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function readOutgoingDraftValues(value: unknown): OutgoingDraftValues | undefined {
  if (!isRecord(value)) return undefined;
  if (typeof value.to !== "string" || typeof value.body !== "string") return undefined;
  const subject = value.subject;
  if (subject !== undefined && subject !== null && typeof subject !== "string") return undefined;
  return {
    to: value.to,
    body: value.body,
    ...(typeof subject === "string" ? { subject } : {}),
  };
}

function readBindingMap(value: unknown): Record<string, string> | undefined {
  if (value === undefined) return {};
  if (!isRecord(value)) return undefined;
  const result: Record<string, string> = {};
  for (const [key, target] of Object.entries(value)) {
    if (typeof target !== "string") return undefined;
    result[key] = target;
  }
  return result;
}

export function readOutgoingDraft(value: unknown): OutgoingDraft | undefined {
  if (!isRecord(value)) return undefined;
  if (typeof value.source !== "string") return undefined;
  if (typeof value.kind !== "string" || !KIND_NAMES.has(value.kind)) return undefined;
  const values = readOutgoingDraftValues(value.values);
  if (values === undefined) return undefined;
  if (!isRecord(value.binding)) return undefined;
  const flags = readBindingMap(value.binding.flags);
  const keys = readBindingMap(value.binding.keys);
  if (flags === undefined || keys === undefined) return undefined;
  const binding: OutgoingDraftBinding = {
    ...(Object.keys(flags).length > 0 ? { flags } : {}),
    ...(Object.keys(keys).length > 0 ? { keys } : {}),
  };
  const replyLink = typeof value.reply_link === "string" ? value.reply_link : undefined;
  return {
    source: value.source,
    kind: value.kind as OutgoingDraftKind,
    values,
    binding,
    ...(replyLink !== undefined ? { reply_link: replyLink } : {}),
  };
}

export function safeReplyLink(draft: OutgoingDraft): string | null {
  const link = draft.reply_link;
  if (typeof link !== "string" || !link.startsWith("https://")) return null;
  if (/\s/.test(link) || hasControlOrLineBreak(link)) return null;
  return link;
}
