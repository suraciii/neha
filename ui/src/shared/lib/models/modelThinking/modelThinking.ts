import type { Model, ProviderProtocol, Thinking, ThinkingLevel } from "@/shared/api";

// How much thought a Model can give, cheapest first. A level's order is the
// same in every surface that offers the choice.
export const THINKING_LEVELS: ThinkingLevel[] = ["off", "minimal", "low", "medium", "high", "max"];

const ANTHROPIC_DEFAULT_BUDGETS: Record<Exclude<ThinkingLevel, "off">, number> = {
  minimal: 1024,
  low: 2048,
  medium: 4096,
  high: 8192,
  max: 16384,
};

// Default API value for one thinking level under a built-in protocol.
// `off` sends no reasoning control under every protocol.
export function defaultThinkingApi(
  level: ThinkingLevel,
  protocol: ProviderProtocol | string,
): string {
  if (level === "off") return "";
  if (protocol === "anthropic_messages") return String(ANTHROPIC_DEFAULT_BUDGETS[level]);
  return level;
}

// Whether a stored thinking wire value is accepted by `protocol`.
// `null` and blank/whitespace strings normalize to "send nothing" and are
// valid on every protocol.
export function thinkingValueCompatible(
  api: string | number | null,
  protocol: ProviderProtocol | string,
): boolean {
  if (api === null) return true;
  if (typeof api === "string" && api.trim() === "") return true;
  if (protocol === "anthropic_messages") {
    return typeof api === "number" && Number.isInteger(api) && api >= 1024;
  }
  return typeof api === "string";
}

// Adapts a stored thinking mapping to `protocol`, preserving offered levels
// (in canonical cheapest-first order), explicit `null` / blank entries, and
// any values already compatible with `protocol`.
export function adaptThinkingToProtocol(
  thinking: Thinking,
  protocol: ProviderProtocol | string,
): Thinking {
  const levels = thinking.levels.map((option) => {
    if (
      option.level === "off" ||
      option.api === null ||
      (typeof option.api === "string" && option.api.trim() === "")
    ) {
      return { level: option.level, api: null };
    }
    if (thinkingValueCompatible(option.api, protocol)) {
      return {
        level: option.level,
        api: typeof option.api === "string" ? option.api.trim() : option.api,
      };
    }
    const next = defaultThinkingApi(option.level, protocol);
    return {
      level: option.level,
      api: protocol === "anthropic_messages" ? Number(next) : next,
    };
  });
  levels.sort((a, b) => THINKING_LEVELS.indexOf(a.level) - THINKING_LEVELS.indexOf(b.level));
  return { levels };
}

// Models under a Provider that carry user-customized thinking values another
// protocol cannot read. Non-custom defaults/legacy mappings adapt silently
// without losing user input and are excluded.
export function modelsWithIncompatibleCustomThinking(
  models: readonly Model[],
  nextProtocol: ProviderProtocol | string,
): Model[] {
  return models.filter((model) => {
    const stated = model.overrides?.thinking;
    if (stated?.mode !== "mapping") return false;
    return stated.levels.some(
      (option) => option.level !== "off" && !thinkingValueCompatible(option.api, nextProtocol),
    );
  });
}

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
