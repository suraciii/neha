import type { ModelOverrides, ProviderProtocol, Thinking, ThinkingLevel } from "@/shared/api";

// How much thought a Model can give, cheapest first. A level's order is the
// same in every surface that offers the choice.
export const THINKING_LEVELS: ThinkingLevel[] = ["off", "minimal", "low", "medium", "high", "max"];

// One level of a Model's thinking mapping, as the Admin edits it: whether the
// Model offers the level at all, and the value its Provider API receives.
export interface ThinkingRow {
  offered: boolean;
  api: string;
}

export type ThinkingRows = Record<ThinkingLevel, ThinkingRow>;

export function emptyThinkingRows(): ThinkingRows {
  const rows = {} as ThinkingRows;
  for (const level of THINKING_LEVELS) rows[level] = { offered: false, api: "" };
  return rows;
}

// The mapping the Model states, laid out as one editable row per level. A level
// with no API value reads as an empty draft, not as a missing level.
export function rowsFromThinking(thinking: Thinking | null): ThinkingRows {
  const rows = emptyThinkingRows();
  for (const option of thinking?.levels ?? []) {
    rows[option.level] = {
      offered: true,
      api: option.api === null ? "" : String(option.api),
    };
  }
  return rows;
}

// Whether a level the Admin typed can be sent as it stands. Anthropic Messages
// reads the value as a token budget, so it needs a whole number of at least
// 1024; the other protocols read a textual effort value.
export function validThinkingApi(api: string, protocol: ProviderProtocol | string): boolean {
  const value = api.trim();
  if (value === "") return true;
  if (protocol !== "anthropic_messages") return true;
  const tokens = Number(value);
  return Number.isInteger(tokens) && tokens >= 1024;
}

// A mapping needs at least one level other than Off, and every offered level
// must hold a value the protocol accepts. `off` always sends no reasoning
// control, whatever value the row held.
export function canSaveMapping(rows: ThinkingRows, protocol: ProviderProtocol | string): boolean {
  const offered = THINKING_LEVELS.filter((level) => level !== "off" && rows[level].offered);
  if (offered.length === 0) return false;
  return THINKING_LEVELS.every(
    (level) => !rows[level].offered || validThinkingApi(rows[level].api, protocol),
  );
}

// The override an Admin's draft states. `disabled` sends no reasoning control
// at all; `mapping` sends the offered levels' values, and `off` never carries a
// value of its own.
export function thinkingOverrideFromRows(
  rows: ThinkingRows,
  protocol: ProviderProtocol | string,
): { mode: "mapping"; levels: { level: ThinkingLevel; api: string | number | null }[] } {
  const levels = THINKING_LEVELS.filter((level) => rows[level].offered).map((level) => {
    const api = rows[level].api.trim();
    const value = protocol === "anthropic_messages" && api !== "" ? Number(api) : api;
    return { level, api: level === "off" || api === "" ? null : value };
  });
  return { mode: "mapping", levels };
}

// The override fields a Model currently states, in the order the dialog shows
// them. A field absent from the record inherits its value.
export function overriddenFields(overrides: ModelOverrides | undefined | null): string[] {
  if (!overrides) return [];
  return Object.entries(overrides)
    .filter(([, value]) => value !== null && value !== undefined)
    .map(([field]) => field);
}
