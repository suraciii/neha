import type { QuestionInput } from "@/shared/api";

// One short-form field as the wire records it.
type QuestionFieldInput = NonNullable<QuestionInput["fields"]>[number];

function readStrings(value: unknown): string[] | null {
  if (!Array.isArray(value)) return null;
  return value.filter((item): item is string => typeof item === "string");
}

function readField(value: unknown): QuestionFieldInput | null {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return null;
  const raw = value as Record<string, unknown>;
  if (typeof raw.id !== "string" || raw.id === "") return null;
  if (typeof raw.label !== "string" || raw.label === "") return null;
  if (raw.kind === "choice" || raw.kind === "multi_choice") {
    const options = readStrings(raw.options);
    if (options === null || options.length === 0) return null;
    return raw.kind === "choice"
      ? { kind: "choice", id: raw.id, label: raw.label, options }
      : { kind: "multi_choice", id: raw.id, label: raw.label, options };
  }
  if (raw.kind === "text") {
    if (raw.placeholder === undefined || raw.placeholder === null) {
      return { kind: "text", id: raw.id, label: raw.label };
    }
    if (typeof raw.placeholder !== "string") return null;
    return { kind: "text", id: raw.id, label: raw.label, placeholder: raw.placeholder };
  }
  if (raw.kind === "boolean") {
    if (
      raw.yes_label !== undefined &&
      raw.yes_label !== null &&
      typeof raw.yes_label !== "string"
    ) {
      return null;
    }
    if (raw.no_label !== undefined && raw.no_label !== null && typeof raw.no_label !== "string") {
      return null;
    }
    return {
      kind: "boolean",
      id: raw.id,
      label: raw.label,
      ...(typeof raw.yes_label === "string" ? { yes_label: raw.yes_label } : {}),
      ...(typeof raw.no_label === "string" ? { no_label: raw.no_label } : {}),
    };
  }
  return null;
}

/**
 * Reads a Question input recorded in a Message Card or event. The input rides
 * as opaque JSON on a Card, so every key is checked before it enters the typed
 * Question view; the newer multi-select and short-form keys must survive this
 * copy.
 */
export function readQuestionInput(value: unknown): QuestionInput | null {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return null;
  const raw = value as Record<string, unknown>;
  if (typeof raw.text !== "string") return null;
  const input: QuestionInput = { text: raw.text };
  const options = readStrings(raw.options);
  if (options !== null) input.options = options;
  if (typeof raw.multi === "boolean") input.multi = raw.multi;
  if (Array.isArray(raw.fields)) {
    const fields = raw.fields.map(readField);
    if (fields.length > 0 && fields.every((field): field is QuestionFieldInput => field !== null)) {
      input.fields = fields;
    }
  }
  if (typeof raw.detail === "string") input.detail = raw.detail;
  return input;
}
