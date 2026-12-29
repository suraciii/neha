// One Model's configuration in a modal: specs and capabilities, reasoning
// levels, and pricing, one tab each. Every field shows the value the Model
// resolves to, and a field the Admin already stated says so. Save compares the
// form with what the Model held and sends one sparse set of overrides, so an
// untouched field keeps inheriting. A price receipt opens the same surface with
// `priceOnly`, where the price is the whole dialog.
import { createMemo, createSignal, createUniqueId, For, onCleanup, Show, untrack } from "solid-js";
import { shortTokens } from "@/entities/provider-model";
import type {
  CatalogModelMatch,
  Model,
  ModelOverrideField,
  ModelOverrides,
  ModelPricing,
  ProviderProtocol,
  ThinkingLevel,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  hasOverrides,
  maxOutputIsAuto,
  metadataUnavailable,
  protocolAllowsUnsetMaxOutput,
  protocolServesSpeech,
  sourceOf,
} from "@/shared/lib/domain";
import {
  canSaveMapping,
  defaultThinkingApi,
  modelLabel,
  rowsFromThinking,
  THINKING_LEVELS,
  type ThinkingRows,
  thinkingOverrideFromRows,
  validThinkingApi,
} from "@/shared/lib/models";
import { microUsdToInput, parseUsdInputToMicroUsd, pricingIsFree } from "@/shared/lib/usage";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import Combobox, { type ComboboxOption } from "@/shared/ui/Combobox";
import ConfirmDialog from "@/shared/ui/ConfirmDialog";
import DialogShell from "@/shared/ui/DialogShell";
import { Field, Input, Select } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import "./ModelConfigDialog.css";

export interface ModelConfigDialogProps {
  model: Model;
  // The Provider's catalog vendor, which names the source of a resolved value.
  vendor: string | null;
  // The Provider's own name, shown beside the Model's name as the subtitle.
  providerName?: string;
  // The Provider's protocol, which decides what a thinking value may hold.
  protocol: ProviderProtocol | string;
  busy: boolean;
  failure?: string | null;
  // A price receipt opens the price alone: no tabs, and only pricing is written.
  priceOnly?: boolean;
  // Every close path (corner Close, scrim, Escape, Cancel) asks this dialog
  // first, so an unsaved draft is confirmed before it is dropped.
  onClose: () => void;
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onReset: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  onSearchCatalog?: (query: string, protocol: ProviderProtocol) => Promise<CatalogModelMatch[]>;
}

const CONTEXT_PRESETS = [128_000, 200_000, 1_000_000];
const MAX_OUTPUT_PRESETS: readonly { value: number; label: string }[] = [
  { value: 16_384, label: "16K" },
  { value: 65_536, label: "64K" },
  { value: 131_072, label: "128K" },
];
// The wire carries both limits as u32 tokens.
const TOKEN_MAX = 4_294_967_295;
const RATE_MAX = microUsdToInput(Number.MAX_SAFE_INTEGER);
// Every field this dialog edits. It never names `enabled`: restoring a Model's
// metadata must not resume a Model the Admin paused.
const EDITOR_FIELDS: readonly ModelOverrideField[] = [
  "context_limit",
  "max_output",
  "reads_images",
  "tools",
  "speech",
  "thinking",
  "pricing",
];

type SpeechRole = NonNullable<Model["speech"]>;
type Tab = "specs" | "thinking" | "pricing";
type ThinkingMode = "inherit" | "disabled" | "mapping";
// What a typed rate says: nothing wrong, or the problem that names itself in
// the field's own message.
type RateProblem = "empty" | "negative" | "format" | "max" | null;

function normalizedProtocol(protocol: ProviderProtocol | string): ProviderProtocol {
  if (protocol === "openai_responses" || protocol === "anthropic_messages") return protocol;
  return "chat_completions";
}

function tokenLabel(tokens: number): string {
  return tokens >= 1_000_000 ? "1M" : `${tokens / 1_000}K`;
}

function mappingLevels(override: ModelOverrides["thinking"] | undefined | null) {
  if (override === null || override === undefined) return null;
  if (override.mode === "disabled") return null;
  return override.levels;
}

// A rate reads as the Admin typed it: an optional dollar sign, a leading dot,
// and at most six decimal places. Classification is local so each field can
// name its own problem; the exact micro-USD conversion stays with the one
// shared parser.
function rateText(raw: string): string {
  const trimmed = raw.trim();
  const unsigned = trimmed.startsWith("$") ? trimmed.slice(1).trim() : trimmed;
  return unsigned.startsWith(".") ? `0${unsigned}` : unsigned;
}

function rateProblem(raw: string): RateProblem {
  const trimmed = raw.trim();
  if (trimmed === "") return "empty";
  const text = rateText(trimmed);
  if (text === "") return "format";
  if (text.startsWith("-")) return "negative";
  if (text === "." || text.startsWith(".")) return "format";
  if (!/^\d+(?:\.\d{0,6})?$/.test(text)) return "format";
  return parseUsdInputToMicroUsd(text) === null ? "max" : null;
}

function rateMicro(raw: string): number | null {
  return rateProblem(raw) === null ? parseUsdInputToMicroUsd(rateText(raw)) : null;
}

function samePricing(left: ModelPricing | null | undefined, right: ModelPricing | null): boolean {
  // Every part of the price schedule counts, including an absent cache rate
  // against an explicit zero: only an untouched form is kept out of the write,
  // which the form's own dirty check decides.
  const normal = (pricing: ModelPricing | null | undefined) =>
    pricing === null || pricing === undefined
      ? null
      : [
          pricing.input,
          pricing.output,
          pricing.cache_read ?? null,
          pricing.cache_write ?? null,
          pricing.reasoning ?? null,
          pricing.audio_input_per_minute ?? null,
          pricing.tts_per_million_chars ?? null,
          pricing.web_search_per_1k ?? null,
          JSON.stringify(pricing.context_over_200k ?? null),
        ];
  return JSON.stringify(normal(left)) === JSON.stringify(normal(right));
}

function numberInvalid(value: string): boolean {
  const digits = value.trim();
  return !/^\d+$/.test(digits) || Number(digits) <= 0 || Number(digits) > TOKEN_MAX;
}

export default function ModelConfigDialog(props: ModelConfigDialogProps) {
  const model = () => props.model;
  const overrides = () => model().overrides ?? {};
  const customized = (field: ModelOverrideField) =>
    overrides()[field] !== null && overrides()[field] !== undefined;

  const hasThinkingField = () => "thinking" in model();
  const speechSupported = () => protocolServesSpeech(props.protocol);
  const speechRoleLabel = (role: SpeechRole | null) => {
    if (role === "transcribe") return t("settings.models.config.speechRole.transcribe");
    if (role === "synthesize") return t("settings.models.config.speechRole.synthesize");
    return t("settings.models.config.speechRole.chat");
  };
  const speechSourceLabel = (source: string | undefined) => {
    switch (source) {
      case "custom":
        return t("settings.models.config.speechRole.source.custom");
      case "catalog":
        return t("settings.models.config.speechRole.source.catalog");
      case "discovered":
        return t("settings.models.config.speechRole.source.discovered");
      case "name":
        return t("settings.models.config.speechRole.source.name");
      case "legacy":
        return t("settings.models.config.speechRole.source.legacy");
      default:
        return t("settings.models.config.speechRole.source.fallback");
    }
  };
  const speechResolvedHint = () =>
    t("settings.models.config.speechRole.current", {
      role: speechRoleLabel(model().speech ?? null),
      source: speechSourceLabel(model().field_sources?.speech?.source),
    });
  const supportsAutoOutput = () => protocolAllowsUnsetMaxOutput(props.protocol);
  const autoOutput = () => maxOutputIsAuto(model(), props.vendor, props.protocol);
  const fallbackMetadata = () => metadataUnavailable(model(), props.vendor);
  const showCatalogFill = () =>
    !props.priceOnly &&
    props.onSearchCatalog !== undefined &&
    (props.vendor === null || fallbackMetadata());
  const pricing = () => model().pricing;
  const initial = untrack(() => {
    const current = props.model;
    const statedThinking = current.overrides?.thinking ?? null;
    const mode: ThinkingMode =
      statedThinking?.mode === "disabled"
        ? "disabled"
        : statedThinking?.mode === "mapping"
          ? "mapping"
          : "inherit";
    const pricing = current.pricing;
    const initialAuto = maxOutputIsAuto(current, props.vendor, props.protocol);
    return {
      context: String(current.context_limit),
      maxOutput: initialAuto ? "" : String(current.max_output),
      readsImages: current.reads_images,
      tools: current.tools,
      speech: current.overrides?.speech ?? null,
      thinkingMode: mode,
      rows:
        statedThinking !== null && statedThinking.mode === "mapping"
          ? rowsFromThinking(statedThinking)
          : rowsFromThinking(current.thinking),
      free: pricingIsFree(pricing),
      priceInput: pricing ? microUsdToInput(pricing.input) : "",
      priceOutput: pricing ? microUsdToInput(pricing.output) : "",
      cacheRead: pricing?.cache_read != null ? microUsdToInput(pricing.cache_read) : "",
      cacheWrite: pricing?.cache_write != null ? microUsdToInput(pricing.cache_write) : "",
      showCache: pricing?.cache_read != null || pricing?.cache_write != null,
    };
  });

  const [tab, setTab] = createSignal<Tab>(untrack(() => props.priceOnly) ? "pricing" : "specs");
  const [context, setContext] = createSignal(initial.context);
  const [maxOutput, setMaxOutput] = createSignal(initial.maxOutput);
  const [readsImages, setReadsImages] = createSignal(initial.readsImages);
  const [tools, setTools] = createSignal(initial.tools);
  const [speech, setSpeech] = createSignal<SpeechRole | null>(initial.speech);
  const [thinkingMode, setThinkingMode] = createSignal<ThinkingMode>(initial.thinkingMode);
  const [rows, setRows] = createSignal<ThinkingRows>(initial.rows);
  const [catalogHits, setCatalogHits] = createSignal<CatalogModelMatch[]>([]);
  const [catalogLoading, setCatalogLoading] = createSignal(false);
  const [catalogApplied, setCatalogApplied] = createSignal(false);
  const [appliedCatalogName, setAppliedCatalogName] = createSignal<string | null>(null);
  let catalogSearchSeq = 0;
  let catalogSearchTimer: ReturnType<typeof setTimeout> | undefined;
  onCleanup(() => {
    catalogSearchSeq += 1;
    if (catalogSearchTimer !== undefined) clearTimeout(catalogSearchTimer);
  });

  function queryCatalog(query: string): void {
    const search = props.onSearchCatalog;
    if (!search) return;
    if (catalogSearchTimer !== undefined) clearTimeout(catalogSearchTimer);
    const seq = ++catalogSearchSeq;
    setCatalogLoading(true);
    const run = async () => {
      try {
        const hits = await search(query, normalizedProtocol(props.protocol));
        if (seq === catalogSearchSeq) setCatalogHits(hits);
      } catch {
        if (seq === catalogSearchSeq) setCatalogHits([]);
      } finally {
        if (seq === catalogSearchSeq) setCatalogLoading(false);
      }
    };
    if (query.trim() === "") {
      void run();
    } else {
      catalogSearchTimer = setTimeout(() => {
        void run();
      }, 150);
    }
  }

  const catalogOptions = createMemo<ComboboxOption[]>(() =>
    catalogHits().map((hit) => {
      const parts: string[] = [];
      if (hit.context_limit != null) parts.push(shortTokens(hit.context_limit));
      if (hit.max_output != null)
        parts.push(`${t("setup.maxOutput")} ${shortTokens(hit.max_output)}`);
      if (hit.reads_images) parts.push(t("bot.model.readsImages"));
      if (hit.thinking?.levels.some((option) => option.level !== "off")) {
        parts.push(t("bot.model.thinking.supported"));
      }
      const label =
        hit.display_name && hit.display_name !== hit.id
          ? `${hit.display_name} (${hit.id})`
          : hit.id;
      return {
        value: `${hit.vendor}/${hit.id}`,
        label,
        description: parts.join(" · "),
      };
    }),
  );

  // A full restore clears every stated field at once, but only when Save
  // confirms it. The draft keeps showing each field as "will reset" so the
  // reader can still undo before anything is written.
  const [resets, setResets] = createSignal<Set<ModelOverrideField>>(new Set());
  const reset = (field: ModelOverrideField) => resets().has(field);
  const speechForcesTools = () => {
    if (!speechSupported()) return false;
    const overrideActive = !reset("speech") && speech() !== null;
    const inheritedSpeech = !customized("speech") && model().speech != null;
    return overrideActive || inheritedSpeech;
  };
  const speechSelectValue = () => (reset("speech") ? "" : (speech() ?? ""));
  const [restoreAll, setRestoreAll] = createSignal(false);
  let restoreSnapshot: Set<ModelOverrideField> | undefined;

  function cancelRestoreAll() {
    if (!restoreAll()) return;
    setRestoreAll(false);
    if (restoreSnapshot !== undefined) setResets(new Set(restoreSnapshot));
    restoreSnapshot = undefined;
  }

  function stageRestoreAll() {
    if (props.busy || restoreAll()) return;
    restoreSnapshot = new Set(resets());
    setRestoreAll(true);
    setResets(new Set(EDITOR_FIELDS.filter((field) => customized(field))));
  }

  function toggleReset(field: ModelOverrideField) {
    // Undo just this field, keeping the other visible reset choices. Only
    // the footer's Undo restore goes back to the pre-restore snapshot.
    setRestoreAll(false);
    restoreSnapshot = undefined;
    setResets((current) => {
      const next = new Set(current);
      if (next.has(field)) next.delete(field);
      else next.add(field);
      return next;
    });
  }

  // Any field edit abandons a staged full restore: the reader is now writing a
  // draft, not clearing it.
  function edit<T>(setter: (value: T) => void, value: T) {
    cancelRestoreAll();
    setter(value);
  }

  function applyCatalogMatch(key: string): void {
    const hit = catalogHits().find((entry) => `${entry.vendor}/${entry.id}` === key);
    if (!hit) return;
    cancelRestoreAll();
    setResets((current) => {
      const next = new Set(current);
      next.delete("context_limit");
      next.delete("max_output");
      next.delete("reads_images");
      next.delete("tools");
      next.delete("thinking");
      return next;
    });
    setContext(hit.context_limit != null ? String(hit.context_limit) : initial.context);
    setMaxOutput(hit.max_output != null ? String(hit.max_output) : initial.maxOutput);
    setReadsImages(hit.reads_images);
    if (!model().is_default) setTools(hit.tools);
    if (hasThinkingField()) {
      if (hit.thinking?.levels.some((option) => option.level !== "off")) {
        setThinkingMode("mapping");
        setRows(rowsFromThinking(hit.thinking));
      } else {
        setThinkingMode("disabled");
      }
    }
    setCatalogApplied(true);
    setAppliedCatalogName(hit.display_name ?? hit.id);
  }
  const row = (level: ThinkingLevel) => rows()[level] ?? { offered: false, api: "" };
  function patchRow(level: ThinkingLevel, patch: Partial<{ offered: boolean; api: string }>) {
    cancelRestoreAll();
    setRows((current) => {
      const existing = current[level] ?? { offered: false, api: "" };
      const nextApi =
        patch.api !== undefined
          ? patch.api
          : patch.offered === true &&
              !existing.offered &&
              level !== "off" &&
              existing.api.trim() === ""
            ? defaultThinkingApi(level, props.protocol)
            : existing.api;
      return { ...current, [level]: { ...existing, ...patch, api: nextApi } };
    });
  }

  const [free, setFree] = createSignal(initial.free);
  const [priceInput, setPriceInput] = createSignal(initial.priceInput);
  const [priceOutput, setPriceOutput] = createSignal(initial.priceOutput);
  const [cacheRead, setCacheRead] = createSignal(initial.cacheRead);
  const [cacheWrite, setCacheWrite] = createSignal(initial.cacheWrite);
  const [showCache, setShowCache] = createSignal(initial.showCache);
  // Pricing is a many-part value: a form the Admin never touched must not
  // rewrite it, while editing any part states the whole schedule it builds.
  const pricingDirty = () =>
    free() !== initial.free ||
    priceInput() !== initial.priceInput ||
    priceOutput() !== initial.priceOutput ||
    cacheRead() !== initial.cacheRead ||
    cacheWrite() !== initial.cacheWrite;

  // A blank max output means "follow the Provider" only when clearing the
  // override actually returns the Model to fallback (unstated) max output.
  // Catalog-backed and discovered Models restore their known cap via Reset.
  const fallbackAutoEligible = () =>
    autoOutput() ||
    (supportsAutoOutput() &&
      customized("max_output") &&
      sourceOf(model(), props.vendor).kind === "fallback");
  const contextValid = () => reset("context_limit") || !numberInvalid(context());
  const outputValid = () =>
    reset("max_output") ||
    (maxOutput().trim() === "" ? fallbackAutoEligible() : !numberInvalid(maxOutput()));
  const thinkingValid = () =>
    reset("thinking") || thinkingMode() !== "mapping" || canSaveMapping(rows(), props.protocol);
  const thinkingOfferedSome = () =>
    THINKING_LEVELS.some((level) => level !== "off" && row(level).offered);

  function buildPricing(): { pricing: ModelPricing | null; ok: boolean } {
    if (free()) {
      return {
        pricing: { input: 0, output: 0, cache_read: 0, cache_write: 0 },
        ok: true,
      };
    }
    const input = rateMicro(priceInput());
    const output = rateMicro(priceOutput());
    const readRaw = cacheRead().trim();
    const writeRaw = cacheWrite().trim();
    const read = readRaw === "" ? null : rateMicro(readRaw);
    const write = writeRaw === "" ? null : rateMicro(writeRaw);
    if (input === null || output === null) return { pricing: null, ok: false };
    if (readRaw !== "" && read === null) return { pricing: null, ok: false };
    if (writeRaw !== "" && write === null) return { pricing: null, ok: false };
    // The dialog edits the four headline rates; every other part of the
    // Model's price schedule stays as it was.
    const current = model().pricing;
    return {
      pricing: {
        input,
        output,
        ...(read !== null ? { cache_read: read } : {}),
        ...(write !== null ? { cache_write: write } : {}),
        ...(current?.reasoning != null ? { reasoning: current.reasoning } : {}),
        ...(current?.audio_input_per_minute != null
          ? { audio_input_per_minute: current.audio_input_per_minute }
          : {}),
        ...(current?.tts_per_million_chars != null
          ? { tts_per_million_chars: current.tts_per_million_chars }
          : {}),
        ...(current?.web_search_per_1k != null
          ? { web_search_per_1k: current.web_search_per_1k }
          : {}),
        ...(current?.context_over_200k != null
          ? { context_over_200k: current.context_over_200k }
          : {}),
      },
      ok: true,
    };
  }
  // An empty input pair with Free off states no price at all: that is the
  // unpriced Model the Admin already had, not an override of zero.
  const pricingUnstated = () =>
    !free() && priceInput().trim() === "" && priceOutput().trim() === "";
  const ratesAllEmpty = () =>
    [priceInput(), priceOutput(), cacheRead(), cacheWrite()].every((rate) => rate.trim() === "");

  const rateError = (label: string, raw: string, required: boolean): string | null => {
    const problem = rateProblem(raw);
    if (problem === null) return null;
    if (problem === "empty") {
      return required ? t("settings.models.config.price.required", { field: label }) : null;
    }
    if (problem === "negative") {
      return t("settings.models.config.price.negative", { field: label });
    }
    if (problem === "max") {
      return t("settings.models.config.price.max", { field: label, max: RATE_MAX });
    }
    return t("settings.models.config.price.format", { field: label });
  };
  const rateErrors = () => {
    if (free() || reset("pricing") || ratesAllEmpty()) {
      return { input: null, output: null, read: null, write: null };
    }
    return {
      input: rateError(t("settings.models.config.price.input"), priceInput(), true),
      output: rateError(t("settings.models.config.price.output"), priceOutput(), true),
      read: rateError(t("settings.models.pricing.cacheRead"), cacheRead(), false),
      write: rateError(t("settings.models.pricing.cacheWrite"), cacheWrite(), false),
    };
  };
  const pricingValid = () => reset("pricing") || free() || ratesAllEmpty() || buildPricing().ok;

  function thinkingChanged(): boolean {
    if (!hasThinkingField()) return false;
    const current = model().overrides?.thinking ?? null;
    if (resets().has("thinking")) return false;
    if (thinkingMode() === "inherit") return current !== null;
    if (thinkingMode() === "disabled") {
      return current === null || current.mode !== "disabled";
    }
    const next = thinkingOverrideFromRows(rows(), props.protocol);
    const stated = mappingLevels(current);
    if (stated === null) return true;
    return JSON.stringify(stated) !== JSON.stringify(next.levels);
  }

  // The one description of what Save writes: the fields the Admin cleared, and
  // the sparse overrides the form states. The dirty check and Save both read
  // it, so an untouched form can never claim a change it would not send.
  function buildWrite(): { cleared: ModelOverrideField[]; stated: ModelOverrides } {
    const cleared: ModelOverrideField[] = [...resets()];
    const stated: ModelOverrides = {};
    const applied = catalogApplied();
    const owns = (field: ModelOverrideField) => !props.priceOnly && !reset(field);
    if (owns("context_limit") && (applied || Number(context()) !== model().context_limit)) {
      stated.context_limit = Number(context());
    }
    if (owns("max_output")) {
      const trimmedOutput = maxOutput().trim();
      if (trimmedOutput === "") {
        if (customized("max_output")) cleared.push("max_output");
      } else {
        const parsedOutput = Number(trimmedOutput);
        if (applied || autoOutput() || parsedOutput !== model().max_output) {
          stated.max_output = parsedOutput;
        }
      }
    }
    if (owns("reads_images") && (applied || readsImages() !== model().reads_images)) {
      stated.reads_images = readsImages();
    }
    if (!props.priceOnly && speechSupported()) {
      if (owns("speech")) {
        const currentSpeech = model().overrides?.speech ?? null;
        if (speech() === null) {
          if (customized("speech")) cleared.push("speech");
        } else if (speech() !== currentSpeech) {
          stated.speech = speech() as SpeechRole;
        }
      }
      // A speech Model cannot call tools; clear an explicit tools override so
      // the speech role's own default applies instead of conflicting with it.
      if (speechForcesTools() && speech() !== initial.speech && model().overrides?.tools === true) {
        cleared.push("tools");
      }
    }
    if (owns("tools") && !speechForcesTools() && (applied || tools() !== model().tools)) {
      stated.tools = tools();
    }
    if (
      !props.priceOnly &&
      hasThinkingField() &&
      !reset("thinking") &&
      (applied || thinkingChanged())
    ) {
      if (thinkingMode() === "inherit") {
        // The Model held an override and the form asks for the inherited
        // levels: clearing the field is the write, not a second override.
        if (model().overrides?.thinking != null) cleared.push("thinking");
      } else if (thinkingMode() === "disabled") {
        stated.thinking = { mode: "disabled" };
      } else {
        stated.thinking = thinkingOverrideFromRows(rows(), props.protocol);
      }
    }
    if (!reset("pricing") && pricingDirty() && !pricingUnstated()) {
      const built = buildPricing();
      if (built.ok && !samePricing(pricing(), built.pricing)) {
        stated.pricing = built.pricing;
      }
    }
    if (!reset("pricing") && pricingUnstated() && customized("pricing")) {
      // Empty inputs with Free off ask for the inherited, possibly unpriced,
      // value back rather than a stated zero.
      cleared.push("pricing");
    }
    return { cleared: [...new Set(cleared)], stated };
  }

  // What the reader typed, whether or not it can be written. An invalid value
  // (a negative rate, an empty context) is still a draft: closing the dialog
  // must ask before dropping it even though Save would refuse it.
  function draftChanged(): boolean {
    if (restoreAll() || resets().size > 0 || catalogApplied()) return true;
    if (!props.priceOnly) {
      if (context() !== initial.context) return true;
      if (maxOutput() !== initial.maxOutput) return true;
      if (readsImages() !== initial.readsImages) return true;
      if (tools() !== initial.tools) return true;
      if (speechSupported() && speech() !== initial.speech) return true;
      if (thinkingMode() !== initial.thinkingMode) return true;
      if (JSON.stringify(rows()) !== JSON.stringify(initial.rows)) return true;
    }
    return pricingDirty();
  }
  const [writing, setWriting] = createSignal(false);
  const [writeFailed, setWriteFailed] = createSignal(false);
  const busy = () => writing() || props.busy;

  const tabs = createMemo<{ value: Tab; label: string }[]>(() => {
    if (props.priceOnly) return [];
    const entries: { value: Tab; label: string }[] = [
      { value: "specs", label: t("settings.models.config.tab.specs") },
    ];
    if (hasThinkingField()) {
      entries.push({ value: "thinking", label: t("settings.models.config.tab.thinking") });
    }
    entries.push({ value: "pricing", label: t("settings.models.config.tab.pricing") });
    return entries;
  });
  // Where the first bad input is, so Save can take the reader to it instead of
  // refusing silently.
  const invalidTab = (): Tab | null => {
    if (!props.priceOnly && (!contextValid() || !outputValid())) return "specs";
    if (!props.priceOnly && !thinkingValid()) return "thinking";
    if (!pricingValid()) return "pricing";
    return null;
  };
  const dirty = createMemo(() => {
    if (restoreAll()) return true;
    // An invalid draft still needs correction or a discard decision. For a
    // valid draft, use the actual changes, not the spelling of the inputs.
    if (invalidTab()) return draftChanged();
    const { cleared, stated } = buildWrite();
    return cleared.length > 0 || Object.keys(stated).length > 0;
  });
  const saveDisabled = () => busy() || !dirty();
  const tabLabel = (value: Tab) => tabs().find((entry) => entry.value === value)?.label ?? "";
  const invalidNotice = () => {
    const invalid = invalidTab();
    if (invalid === null || invalid === tab()) return "";
    return t("settings.models.config.checkTab", { tab: tabLabel(invalid) });
  };

  const titleId = createUniqueId();
  let body: HTMLDivElement | undefined;
  async function save() {
    if (saveDisabled()) return;
    setWriteFailed(false);
    const invalid = invalidTab();
    if (invalid !== null) {
      setTab(invalid);
      queueMicrotask(() => {
        body?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus();
      });
      return;
    }
    // The reset and sparse override are separate commands, but the reader
    // must see one continuous save, even between the two refreshed reads.
    const id = model().id;
    setWriting(true);
    try {
      const all = restoreAll();
      const { cleared, stated } = all ? { cleared: [], stated: {} } : buildWrite();
      if ((all || cleared.length) && !(await props.onReset(id, cleared))) {
        setWriteFailed(true);
        return;
      }
      if (Object.keys(stated).length > 0 && !(await props.onSet(id, stated))) {
        setWriteFailed(true);
        return;
      }
      props.onClose();
    } finally {
      setWriting(false);
    }
  }

  const [confirmingClose, setConfirmingClose] = createSignal(false);
  function requestClose() {
    if (busy()) return;
    if (dirty()) {
      setConfirmingClose(true);
      return;
    }
    props.onClose();
  }

  const canRestoreAll = () =>
    !props.priceOnly &&
    (hasOverrides(model().overrides) || sourceOf(model(), props.vendor).kind === "legacy");

  // The accessible name says which field and Model a reset clears, so several
  // rows never share one name.
  const resetLink = (name: ModelOverrideField, label: string) => (
    <Show when={customized(name)}>
      <Button
        variant="link"
        size="sm"
        class="model-config__reset"
        ariaLabel={t("model.field.resetFor", { field: label, name: modelLabel(model()) })}
        ariaPressed={reset(name)}
        disabled={busy()}
        onClick={() => toggleReset(name)}
      >
        {reset(name) ? t("settings.models.config.undoReset") : t("settings.models.config.reset")}
      </Button>
    </Show>
  );

  const SpecField = (options: {
    field: ModelOverrideField;
    label: string;
    inputId: string;
    name: string;
    value: string;
    placeholder?: string;
    error?: string;
    onInput: (value: string) => void;
    presets: { label: string; value: string }[];
    hint?: string;
  }) => (
    <div class="model-config__spec">
      <div class="model-config__label-row">
        <label class="field__label" for={options.inputId}>
          {options.label}
        </label>
        {resetLink(options.field, options.label)}
      </div>
      <Field forId={options.inputId} error={options.error}>
        <Input
          id={options.inputId}
          class="mono"
          name={options.name}
          inputmode="numeric"
          maxlength={10}
          placeholder={options.placeholder}
          value={reset(options.field) ? "" : options.value}
          ariaInvalid={Boolean(options.error)}
          disabled={busy() || reset(options.field)}
          onInput={(event) => edit(options.onInput, event.currentTarget.value)}
        />
      </Field>
      <div class="model-config__presets">
        <For each={options.presets}>
          {(preset) => (
            <button
              class="model-config__preset"
              type="button"
              aria-label={
                preset.value === ""
                  ? t("settings.models.config.maxOutput.auto")
                  : `${options.label} ${preset.label}`
              }
              aria-pressed={
                !reset(options.field) && options.value.trim() === preset.value ? "true" : "false"
              }
              disabled={busy() || reset(options.field)}
              onClick={() => edit(options.onInput, preset.value)}
            >
              {preset.label}
            </button>
          )}
        </For>
      </div>
      <Show when={reset(options.field)}>
        <span class="field__hint">{t("settings.models.config.willReset")}</span>
      </Show>
      <Show when={!reset(options.field) && options.hint}>
        <span class="field__hint">{options.hint}</span>
      </Show>
    </div>
  );

  const RateField = (options: {
    label: string;
    inputId: string;
    name: string;
    value: string;
    placeholder: string;
    error: string | null;
    onInput: (value: string) => void;
  }) => (
    <Field label={options.label} forId={options.inputId} error={options.error ?? undefined}>
      <Input
        id={options.inputId}
        class="mono"
        name={options.name}
        inputmode="decimal"
        maxlength={20}
        placeholder={options.placeholder}
        value={options.value}
        disabled={busy()}
        onInput={(event) => edit(options.onInput, event.currentTarget.value)}
      />
    </Field>
  );

  const footer = () => (
    <footer class="dialog__foot model-config__foot">
      <Show when={writeFailed()}>
        <span class="model-config__write-error" role="alert">
          {props.failure || t("settings.models.config.saveError")}
        </span>
      </Show>
      <Show when={restoreAll() && !writeFailed()}>
        <span class="model-config__restore-note" role="status">
          {t("settings.models.config.restoreAllNotice")}
        </span>
      </Show>
      <Show when={canRestoreAll() || restoreAll()}>
        <Button
          variant="link"
          class="model-config__foot-action"
          ariaDescribedBy={restoreAll() ? undefined : "model-config-restore-scope"}
          disabled={busy()}
          onClick={() => {
            if (restoreAll()) {
              cancelRestoreAll();
              return;
            }
            stageRestoreAll();
          }}
        >
          {restoreAll()
            ? t("settings.models.config.undoRestore")
            : t("settings.models.config.restoreAll")}
        </Button>
      </Show>
      <Button variant="quiet" disabled={busy()} onClick={requestClose}>
        {t("common.cancel")}
      </Button>
      <Button variant="primary" type="button" disabled={saveDisabled()} onClick={() => void save()}>
        {t("settings.models.config.save")}
      </Button>
    </footer>
  );

  return (
    <>
      <DialogShell
        class="model-config"
        size="md"
        busy={busy()}
        closeLabel={t("common.close")}
        labelledBy={titleId}
        headerContent={() => (
          <h2 class="dialog__title model-config__title" id={titleId}>
            {modelLabel(model())}
            <Show when={props.providerName}>
              <small class="model-config__provider">{props.providerName}</small>
            </Show>
          </h2>
        )}
        data-catalog={String(showCatalogFill())}
        data-price-only={String(props.priceOnly === true)}
        onClose={requestClose}
        onEscape={() => {
          if (busy()) return false;
          if (dirty()) {
            setConfirmingClose(true);
            return false;
          }
          return true;
        }}
        customFooter={footer()}
      >
        <div class="model-config__body" ref={body}>
          <Show when={!props.priceOnly}>
            <SegmentedControl<Tab>
              class="model-config__tabs"
              label={t("settings.models.config.tabs")}
              value={tab()}
              disabled={busy()}
              items={tabs().map((entry) => ({
                ...entry,
                icon: invalidTab() === entry.value ? ("alert" as const) : undefined,
              }))}
              onChange={(value) => {
                setTab(value);
                const scroller = body?.closest<HTMLElement>(".dialog__body");
                if (scroller) scroller.scrollTop = 0;
              }}
            />
            <span class="model-config__notice" role="status">
              {invalidNotice()}
            </span>
          </Show>

          <Show when={!props.priceOnly && tab() === "specs"}>
            <Show when={fallbackMetadata()}>
              <p class="field__hint">{t("settings.models.config.fallbackHint")}</p>
            </Show>
            <Show when={showCatalogFill()}>
              <Field
                label={t("settings.models.config.catalogFill")}
                hint={
                  appliedCatalogName()
                    ? t("settings.models.config.catalogFill.applied", {
                        name: appliedCatalogName() as string,
                      })
                    : t("settings.models.config.catalogFill.hint")
                }
              >
                <Combobox
                  label={t("settings.models.config.catalogFill")}
                  value=""
                  items={catalogOptions()}
                  placeholder={
                    appliedCatalogName() ?? t("settings.models.config.catalogFill.placeholder")
                  }
                  searchPlaceholder={t("settings.models.config.catalogFill.search")}
                  emptyLabel={(query) => {
                    if (catalogLoading()) return t("common.loading");
                    const trimmed = query.trim();
                    return trimmed === ""
                      ? t("settings.models.config.catalogFill.emptyAll")
                      : t("settings.models.config.catalogFill.empty", { query: trimmed });
                  }}
                  remoteFilter
                  disabled={busy()}
                  onQueryChange={queryCatalog}
                  onChange={applyCatalogMatch}
                  maxWidth={440}
                />
              </Field>
            </Show>

            <section class="model-config__group" aria-label={t("settings.models.config.length")}>
              <h3 class="model-config__heading">
                {t("settings.models.config.length")}
                <small>{t("settings.models.config.length.unit")}</small>
              </h3>
              <div class="model-config__duo">
                <SpecField
                  field="context_limit"
                  label={t("settings.models.config.length.context")}
                  inputId="model-context-limit"
                  name="model_context_limit"
                  value={context()}
                  error={contextValid() ? undefined : t("settings.models.config.numberInvalid")}
                  onInput={setContext}
                  presets={CONTEXT_PRESETS.map((preset) => ({
                    label: tokenLabel(preset),
                    value: String(preset),
                  }))}
                />
                <SpecField
                  field="max_output"
                  label={t("settings.models.config.length.maxOutput")}
                  inputId="model-max-output"
                  name="model_max_output"
                  value={maxOutput()}
                  placeholder={
                    fallbackAutoEligible() ? t("settings.models.config.maxOutput.auto") : undefined
                  }
                  error={outputValid() ? undefined : t("settings.models.config.numberInvalid")}
                  onInput={setMaxOutput}
                  hint={
                    fallbackAutoEligible() && maxOutput().trim() === ""
                      ? t("settings.models.config.maxOutput.autoHint")
                      : undefined
                  }
                  presets={[
                    ...(fallbackAutoEligible()
                      ? [
                          {
                            label: t("settings.models.config.maxOutput.autoPreset"),
                            value: "",
                          },
                        ]
                      : []),
                    ...MAX_OUTPUT_PRESETS.map((preset) => ({
                      label: preset.label,
                      value: String(preset.value),
                    })),
                  ]}
                />
              </div>
            </section>

            <section
              class="model-config__group"
              aria-label={t("settings.models.config.capabilities")}
            >
              <h3 class="model-config__heading">{t("settings.models.config.capabilities")}</h3>
              <Show when={speechSupported()}>
                <div class="model-config__spec">
                  <div class="model-config__label-row">
                    <label class="field__label" for="model-speech-role">
                      {t("settings.models.config.speechRole")}
                    </label>
                    {resetLink("speech", t("settings.models.config.speechRole"))}
                  </div>
                  <Field forId="model-speech-role">
                    <Select
                      id="model-speech-role"
                      name="model_speech_role"
                      value={speechSelectValue()}
                      disabled={busy() || model().is_default || reset("speech")}
                      onChange={(event) => {
                        const value = event.currentTarget.value;
                        edit(setSpeech, value === "" ? null : (value as SpeechRole));
                      }}
                    >
                      <option value="">{t("settings.models.config.speechRole.inherit")}</option>
                      <option value="transcribe">
                        {t("settings.models.config.speechRole.transcribe")}
                      </option>
                      <option value="synthesize">
                        {t("settings.models.config.speechRole.synthesize")}
                      </option>
                    </Select>
                  </Field>
                  <span class="field__hint">{speechResolvedHint()}</span>
                  <Show when={model().is_default}>
                    <p class="field__hint">
                      {t("settings.models.config.speechRole.defaultDisabled")}
                    </p>
                  </Show>
                  <Show when={reset("speech")}>
                    <span class="field__hint">{t("settings.models.config.willReset")}</span>
                  </Show>
                </div>
              </Show>
              <div class="model-config__label-row">
                <Checkbox
                  class="model-config__check"
                  name="model_reads_images"
                  checked={reset("reads_images") ? false : readsImages()}
                  disabled={busy() || reset("reads_images")}
                  onChange={(value) => edit(setReadsImages, value)}
                >
                  <span>{t("bot.model.readsImages")}</span>
                </Checkbox>
                {resetLink("reads_images", t("bot.model.readsImages"))}
              </div>
              <div class="model-config__label-row">
                <Checkbox
                  class="model-config__check"
                  name="model_tools"
                  checked={reset("tools") || speechForcesTools() ? false : tools()}
                  disabled={busy() || reset("tools") || model().is_default || speechForcesTools()}
                  onChange={(value) => edit(setTools, value)}
                >
                  <span>{t("bot.model.callsTools")}</span>
                </Checkbox>
                {resetLink("tools", t("bot.model.callsTools"))}
              </div>
              <Show when={model().is_default}>
                <p class="field__hint">{t("model.metadata.defaultTools")}</p>
              </Show>
              <Show when={speechForcesTools()}>
                <p class="field__hint">{t("settings.models.config.speechRole.toolsOff")}</p>
              </Show>
              <Show
                when={!model().is_default && !tools() && !reset("tools") && !speechForcesTools()}
              >
                <p class="field__hint">{t("settings.models.config.toolsNotDefault")}</p>
              </Show>
            </section>
          </Show>

          <Show when={!props.priceOnly && tab() === "thinking" && hasThinkingField()}>
            <section
              class="model-config__group"
              aria-label={t("settings.models.config.tab.thinking")}
            >
              <div class="model-config__label-row">
                <h3 class="model-config__heading">{t("settings.models.config.thinking.mode")}</h3>
                {resetLink("thinking", t("settings.models.config.tab.thinking"))}
              </div>
              <SegmentedControl<ThinkingMode>
                class="model-config__mode"
                label={t("settings.models.config.thinking.mode")}
                value={thinkingMode()}
                disabled={busy() || reset("thinking")}
                items={[
                  { value: "inherit", label: t("settings.models.config.thinking.inherit") },
                  { value: "disabled", label: t("settings.models.config.thinking.none") },
                  { value: "mapping", label: t("settings.models.config.thinking.mapping") },
                ]}
                onChange={(value) => edit(setThinkingMode, value)}
              />
              <Show when={reset("thinking")}>
                <p class="field__hint">{t("settings.models.config.willReset")}</p>
              </Show>
              <Show when={!reset("thinking") && thinkingMode() === "inherit"}>
                <p class="field__hint">{t("settings.models.config.thinking.inheritHint")}</p>
              </Show>
              <Show when={!reset("thinking") && thinkingMode() === "disabled"}>
                <p class="field__hint">{t("settings.models.config.thinking.noneHint")}</p>
              </Show>
              <Show when={!reset("thinking") && thinkingMode() === "mapping"}>
                <div class="model-config__levels">
                  <div class="model-config__level model-config__level--key" aria-hidden="true">
                    <span>{t("settings.models.config.thinking.levels")}</span>
                    <span>
                      {props.protocol === "anthropic_messages"
                        ? t("settings.models.config.thinking.budget")
                        : t("settings.models.config.thinking.api")}
                    </span>
                  </div>
                  <For each={THINKING_LEVELS}>
                    {(level) => (
                      <div class="model-config__level">
                        <Checkbox
                          name={`thinking_offered_${level}`}
                          checked={row(level).offered}
                          disabled={busy()}
                          onChange={(offered) => patchRow(level, { offered })}
                        >
                          <span>{t(`level.${level}`)}</span>
                        </Checkbox>
                        <Show
                          when={level !== "off"}
                          fallback={
                            <span class="model-config__level-static">
                              {t("settings.models.config.thinking.offSendsNothing")}
                            </span>
                          }
                        >
                          <Input
                            class="mono"
                            name={`thinking_api_${level}`}
                            inputmode={
                              props.protocol === "anthropic_messages" ? "numeric" : undefined
                            }
                            value={row(level).api}
                            placeholder={t("settings.models.thinking.value")}
                            ariaLabel={t("settings.models.thinking.valueFor", {
                              level: t(`level.${level}`),
                            })}
                            ariaInvalid={
                              row(level).offered &&
                              !validThinkingApi(row(level).api, props.protocol)
                            }
                            disabled={busy() || !row(level).offered}
                            onInput={(event) => patchRow(level, { api: event.currentTarget.value })}
                          />
                        </Show>
                      </div>
                    )}
                  </For>
                  <Show when={!canSaveMapping(rows(), props.protocol)}>
                    <p class="field__error" role="alert">
                      {thinkingOfferedSome()
                        ? t("settings.models.config.thinkingInvalid")
                        : t("settings.models.config.thinking.needLevel")}
                    </p>
                  </Show>
                </div>
              </Show>
            </section>
          </Show>

          <Show when={props.priceOnly || tab() === "pricing"}>
            <section
              class="model-config__group"
              aria-label={t("settings.models.config.tab.pricing")}
            >
              <div class="model-config__label-row">
                <h3 class="model-config__heading">
                  {t("settings.models.config.price.heading")}
                  <small>{t("settings.models.config.price.unit")}</small>
                </h3>
                {resetLink("pricing", t("settings.models.config.tab.pricing"))}
              </div>
              <Checkbox
                class="model-config__check"
                name="model_pricing_free"
                checked={free()}
                disabled={busy() || reset("pricing")}
                onChange={(value) => edit(setFree, value)}
              >
                <span>{t("settings.models.config.price.free")}</span>
              </Checkbox>
              <Show when={reset("pricing")}>
                <p class="field__hint">{t("settings.models.config.willReset")}</p>
              </Show>
              <Show when={!free() && !reset("pricing")}>
                <div class="model-config__duo">
                  <RateField
                    label={t("settings.models.config.price.input")}
                    inputId="model-pricing-input"
                    name="model_pricing_input"
                    value={priceInput()}
                    placeholder={t("settings.models.config.price.notSet")}
                    error={rateErrors().input}
                    onInput={setPriceInput}
                  />
                  <RateField
                    label={t("settings.models.config.price.output")}
                    inputId="model-pricing-output"
                    name="model_pricing_output"
                    value={priceOutput()}
                    placeholder={t("settings.models.config.price.notSet")}
                    error={rateErrors().output}
                    onInput={setPriceOutput}
                  />
                </div>
                <div class="model-config__cache">
                  <Button
                    class="model-config__cache-toggle"
                    variant="link"
                    ariaExpanded={showCache()}
                    disabled={busy()}
                    onClick={() => {
                      if (rateErrors().read || rateErrors().write) {
                        edit(setShowCache, true);
                        queueMicrotask(() => {
                          body
                            ?.querySelector<HTMLElement>(
                              ".model-config__cache-fields [aria-invalid='true']",
                            )
                            ?.focus();
                        });
                        return;
                      }
                      setShowCache(!showCache());
                    }}
                  >
                    {t("settings.models.pricing.advanced")}
                    <Icon name={showCache() ? "chevron-up" : "chevron-down"} size="sm" />
                  </Button>
                  <Show when={showCache()}>
                    <div class="model-config__duo model-config__cache-fields">
                      <RateField
                        label={t("settings.models.pricing.cacheRead")}
                        inputId="model-pricing-cache-read"
                        name="model_pricing_cache_read"
                        value={cacheRead()}
                        placeholder={t("settings.models.config.price.optional")}
                        error={rateErrors().read}
                        onInput={setCacheRead}
                      />
                      <RateField
                        label={t("settings.models.pricing.cacheWrite")}
                        inputId="model-pricing-cache-write"
                        name="model_pricing_cache_write"
                        value={cacheWrite()}
                        placeholder={t("settings.models.config.price.optional")}
                        error={rateErrors().write}
                        onInput={setCacheWrite}
                      />
                    </div>
                  </Show>
                </div>
                <Show when={ratesAllEmpty()}>
                  <p class="field__hint">
                    {pricing() != null || customized("pricing")
                      ? t("settings.models.config.price.inheritHint")
                      : t("settings.models.config.price.unpricedHint")}
                  </p>
                </Show>
                <Show
                  when={
                    pricingDirty() &&
                    pricingValid() &&
                    (!pricingUnstated() || customized("pricing"))
                  }
                >
                  <p class="field__hint">{t("settings.models.config.price.futureOnly")}</p>
                </Show>
              </Show>
            </section>
          </Show>

          <span class="sr-only" id="model-config-restore-scope">
            {t("settings.models.config.restoreAllScope")}
          </span>
        </div>
      </DialogShell>
      <Show when={confirmingClose()}>
        <ConfirmDialog
          class="model-config__confirm"
          title={t("settings.models.config.unsaved.title")}
          message={t("settings.models.config.unsaved.message")}
          cancelLabel={t("settings.models.config.unsaved.stay")}
          confirmLabel={t("settings.models.config.unsaved.discard")}
          closeLabel={t("common.close")}
          tone="danger"
          onCancel={() => setConfirmingClose(false)}
          onConfirm={() => {
            setConfirmingClose(false);
            props.onClose();
          }}
        />
      </Show>
    </>
  );
}
