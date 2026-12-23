// The Question Card's own view of the wire shapes. The generated record types
// gain `multi`, `fields`, `options` and `answers` with the Space that serves
// them; reading the input structurally keeps the Card working against an older
// generated file and an older record alike.

import type { QuestionInput } from "@/shared/api";
import { type Locale, locale, t } from "@/shared/i18n";
import { readQuestionInput as readWireQuestionInput } from "@/shared/lib/chat";

export type QuestionFieldView =
  | { kind: "choice"; id: string; label: string; options: string[] }
  | { kind: "multi_choice"; id: string; label: string; options: string[] }
  | { kind: "text"; id: string; label: string; placeholder: string | null }
  | {
      kind: "boolean";
      id: string;
      label: string;
      yesLabel: string | null;
      noLabel: string | null;
    };

export interface QuestionInputView {
  text: string;
  options: string[];
  detail: string | null;
  multi: boolean;
  fields: QuestionFieldView[];
}

export type QuestionMode = "single" | "multi" | "form";

/** One field's answer while the form is still being filled in. */
export interface QuestionFieldDraft {
  option?: number | null;
  options?: number[];
  text?: string;
  boolean?: boolean | null;
}

/**
 * The draft a Question Card keeps beside its controls. Every mode shares this
 * shape so a dock can fold the Card and restore the same answer later without
 * knowing which mode asked it.
 */
export interface QuestionDraft {
  option: number | null;
  options: number[];
  answers: Record<string, QuestionFieldDraft>;
  text: string;
}

export interface QuestionFieldAnswerView {
  id: string;
  option?: number;
  options?: number[];
  text?: string;
  boolean?: boolean;
}

export type QuestionDecisionView =
  | {
      kind: "answered";
      text: string;
      option?: number;
      options?: number[];
      answers?: QuestionFieldAnswerView[];
    }
  | { kind: "skipped" };

type QuestionFieldInput = NonNullable<QuestionInput["fields"]>[number];

function toFieldView(field: QuestionFieldInput): QuestionFieldView {
  switch (field.kind) {
    case "choice":
      return { kind: "choice", id: field.id, label: field.label, options: [...field.options] };
    case "multi_choice":
      return {
        kind: "multi_choice",
        id: field.id,
        label: field.label,
        options: [...field.options],
      };
    case "text":
      return {
        kind: "text",
        id: field.id,
        label: field.label,
        placeholder: field.placeholder ?? null,
      };
    case "boolean":
      return {
        kind: "boolean",
        id: field.id,
        label: field.label,
        yesLabel: field.yes_label ?? null,
        noLabel: field.no_label ?? null,
      };
  }
}

/** Reads one recorded Question input, including the newer multi and form keys. */
export function readQuestionInput(input: unknown): QuestionInputView {
  const parsed = readWireQuestionInput(input);
  if (parsed === null) {
    return { text: "", options: [], detail: null, multi: false, fields: [] };
  }
  return {
    text: parsed.text,
    options: parsed.options ?? [],
    detail: parsed.detail ?? null,
    multi: parsed.multi === true,
    fields: (parsed.fields ?? []).map(toFieldView),
  };
}

export function questionMode(input: QuestionInputView): QuestionMode {
  if (input.fields.length > 0) return "form";
  if (input.multi && input.options.length > 0) return "multi";
  return "single";
}

function readIndices(value: unknown): number[] {
  if (!Array.isArray(value)) return [];
  return value.filter((item): item is number => typeof item === "number");
}

function readAnswerDraft(value: unknown): QuestionFieldDraft | null {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return null;
  const raw = value as Record<string, unknown>;
  const answer: QuestionFieldDraft = {};
  if (typeof raw.option === "number" || raw.option === null) answer.option = raw.option;
  if (Array.isArray(raw.options)) answer.options = readIndices(raw.options);
  if (typeof raw.text === "string") answer.text = raw.text;
  if (typeof raw.boolean === "boolean" || raw.boolean === null) answer.boolean = raw.boolean;
  return answer;
}

/** Copies a stored or parent-supplied draft into the complete shape. */
export function normalizeQuestionDraft(
  draft: Partial<QuestionDraft> | null | undefined,
): QuestionDraft {
  const answers: Record<string, QuestionFieldDraft> = {};
  const rawAnswers = draft?.answers;
  if (rawAnswers !== null && typeof rawAnswers === "object") {
    for (const [id, value] of Object.entries(rawAnswers)) {
      const answer = readAnswerDraft(value);
      if (answer !== null) answers[id] = answer;
    }
  }
  return {
    option: typeof draft?.option === "number" ? draft.option : null,
    options: Array.isArray(draft?.options)
      ? draft.options.filter((value) => typeof value === "number")
      : [],
    answers,
    text: typeof draft?.text === "string" ? draft.text : "",
  };
}

/** Unique, in-range option indices in option order. */
export function normalizeIndices(values: readonly number[] | undefined, count: number): number[] {
  if (values === undefined) return [];
  const seen = new Set<number>();
  for (const value of values) {
    if (Number.isInteger(value) && value >= 0 && value < count) seen.add(value);
  }
  return [...seen].sort((left, right) => left - right);
}

export function hasAnswerDraft(answer: QuestionFieldDraft | null | undefined): boolean {
  if (answer === null || answer === undefined) return false;
  return (
    typeof answer.option === "number" ||
    (answer.options?.length ?? 0) > 0 ||
    (answer.text !== undefined && answer.text.trim() !== "") ||
    typeof answer.boolean === "boolean"
  );
}

export function hasQuestionDraft(draft: Partial<QuestionDraft> | null | undefined): boolean {
  if (draft === null || draft === undefined) return false;
  return (
    typeof draft.option === "number" ||
    (draft.options?.length ?? 0) > 0 ||
    Object.values(draft.answers ?? {}).some(hasAnswerDraft) ||
    (draft.text !== undefined && draft.text.trim() !== "")
  );
}

export interface QuestionInitialState {
  option: number | null;
  options: number[];
  answers: Record<string, QuestionFieldDraft>;
}

/** Keeps only the parts of a stored draft that belong to this Question's mode. */
export function initialQuestionState(
  input: QuestionInputView,
  draft: QuestionDraft,
): QuestionInitialState {
  const mode = questionMode(input);
  if (mode === "single") {
    const option = draft.option;
    return {
      option:
        option !== null && Number.isInteger(option) && option >= 0 && option < input.options.length
          ? option
          : null,
      options: [],
      answers: {},
    };
  }
  if (mode === "multi") {
    return {
      option: null,
      options: normalizeIndices(draft.options, input.options.length),
      answers: {},
    };
  }
  const answers: Record<string, QuestionFieldDraft> = {};
  for (const field of input.fields) {
    const answer = draft.answers[field.id];
    if (answer === undefined) continue;
    switch (field.kind) {
      case "choice":
        if (
          typeof answer.option === "number" &&
          Number.isInteger(answer.option) &&
          answer.option >= 0 &&
          answer.option < field.options.length
        ) {
          answers[field.id] = { option: answer.option };
        }
        break;
      case "multi_choice": {
        const chosen = normalizeIndices(answer.options, field.options.length);
        if (chosen.length > 0) answers[field.id] = { options: chosen };
        break;
      }
      case "text":
        if (typeof answer.text === "string" && answer.text.trim() !== "") {
          answers[field.id] = { text: answer.text };
        }
        break;
      case "boolean":
        if (typeof answer.boolean === "boolean") {
          answers[field.id] = { boolean: answer.boolean };
        }
        break;
    }
  }
  return { option: null, options: [], answers };
}

function listSeparator(language: Locale): string {
  return language === "zh-CN" ? "、" : ", ";
}

export function booleanYesLabel(
  field: Extract<QuestionFieldView, { kind: "boolean" }>,
  language: Locale = locale(),
): string {
  return field.yesLabel?.trim()
    ? field.yesLabel.trim()
    : t("chat.question.yes", undefined, language);
}

export function booleanNoLabel(
  field: Extract<QuestionFieldView, { kind: "boolean" }>,
  language: Locale = locale(),
): string {
  return field.noLabel?.trim() ? field.noLabel.trim() : t("chat.question.no", undefined, language);
}

/** The chosen labels of a multi-select choice, in option order. */
export function selectedOptionLabels(
  options: readonly string[],
  indices: readonly number[],
  language: Locale = locale(),
): string {
  return normalizeIndices(indices, options.length)
    .map((index) => options[index])
    .filter((label): label is string => label !== undefined)
    .join(listSeparator(language));
}

/** The readable summary of a multi-select Question's answer. */
export function summarizeMultiAnswer(
  options: readonly string[],
  indices: readonly number[],
  note: string,
  language: Locale = locale(),
): string {
  const labels = selectedOptionLabels(options, indices, language);
  const trimmed = note.trim();
  return [labels, trimmed].filter((part) => part !== "").join("\n");
}

export interface FormAnswerSummary {
  text: string;
  answers: QuestionFieldAnswerView[];
}

/**
 * Builds the multi-line `Label: Value` summary and the structured answers for
 * the fields the User actually answered. Unanswered fields are left out; the
 * supplementary note follows the fields when present.
 */
export function summarizeFormAnswer(
  fields: readonly QuestionFieldView[],
  answers: Readonly<Record<string, QuestionFieldDraft>>,
  note: string,
  language: Locale = locale(),
): FormAnswerSummary {
  const lines: string[] = [];
  const structured: QuestionFieldAnswerView[] = [];
  for (const field of fields) {
    const answer = answers[field.id];
    if (answer === undefined) continue;
    switch (field.kind) {
      case "choice": {
        if (
          typeof answer.option !== "number" ||
          !Number.isInteger(answer.option) ||
          answer.option < 0 ||
          answer.option >= field.options.length
        ) {
          break;
        }
        const label = field.options[answer.option];
        if (label === undefined) break;
        structured.push({ id: field.id, option: answer.option });
        lines.push(`${field.label}: ${label}`);
        break;
      }
      case "multi_choice": {
        const chosen = normalizeIndices(answer.options, field.options.length);
        if (chosen.length === 0) break;
        structured.push({ id: field.id, options: chosen });
        lines.push(`${field.label}: ${selectedOptionLabels(field.options, chosen, language)}`);
        break;
      }
      case "text": {
        const text = answer.text?.trim() ?? "";
        if (text === "") break;
        structured.push({ id: field.id, text });
        lines.push(`${field.label}: ${text}`);
        break;
      }
      case "boolean": {
        if (typeof answer.boolean !== "boolean") break;
        const label = answer.boolean
          ? booleanYesLabel(field, language)
          : booleanNoLabel(field, language);
        structured.push({ id: field.id, boolean: answer.boolean });
        lines.push(`${field.label}: ${label}`);
        break;
      }
    }
  }
  const trimmed = note.trim();
  if (trimmed !== "") {
    lines.push(`${t("chat.question.note", undefined, language)}: ${trimmed}`);
  }
  return { text: lines.join("\n"), answers: structured };
}
