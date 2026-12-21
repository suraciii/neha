// One Model's configuration, on one screen: its specs, its capabilities, its
// thinking levels, and its pricing. Every field shows the value the Model
// resolves to; a field the Admin has already stated says so. Save compares the
// form with what the Model held and sends one sparse set of overrides, so an
// untouched field keeps inheriting.
import { createMemo, createSignal, For, onCleanup, Show, untrack } from "solid-js";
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
  sourceOf,
} from "@/shared/lib/domain";
import {
  canSaveMapping,
  rowsFromThinking,
  THINKING_LEVELS,
  type ThinkingRows,
  thinkingOverrideFromRows,
} from "@/shared/lib/models";
import { microUsdToInput, parseUsdInputToMicroUsd, pricingIsFree } from "@/shared/lib/usage";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import Combobox, { type ComboboxOption } from "@/shared/ui/Combobox";
import { Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { shortTokens } from "@/shared/ui/ModelCaps";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import "./ModelConfigDialog.css";

export interface ModelConfigDialogProps {
  model: Model;
  // The Provider's catalog vendor, which names the source of a resolved value.
  vendor: string | null;
  // The Provider's protocol, which decides what a thinking value may hold.
  protocol: ProviderProtocol | string;
  busy: boolean;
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
          JSON.stringify(pricing.context_over_200k ?? null),
        ];
  return JSON.stringify(normal(left)) === JSON.stringify(normal(right));
}

export default function ModelConfigDialog(props: ModelConfigDialogProps) {
  const model = () => props.model;
  const overrides = () => model().overrides ?? {};
  const customized = (field: ModelOverrideField) =>
    overrides()[field] !== null && overrides()[field] !== undefined;

  const [resets, setResets] = createSignal<Set<ModelOverrideField>>(new Set());
  const reset = (field: ModelOverrideField) => resets().has(field);
  const toggleReset = (field: ModelOverrideField) => {
    setResets((current) => {
      const next = new Set(current);
      if (next.has(field)) next.delete(field);
      else next.add(field);
      return next;
    });
  };

  const hasThinkingField = () => "thinking" in model();
  const supportsAutoOutput = () => protocolAllowsUnsetMaxOutput(props.protocol);
  const autoOutput = () => maxOutputIsAuto(model(), props.vendor, props.protocol);
  const fallbackMetadata = () => metadataUnavailable(model(), props.vendor);
  const showCatalogFill = () =>
    props.onSearchCatalog !== undefined && (props.vendor === null || fallbackMetadata());
  const pricing = () => model().pricing;
  type ThinkingMode = "inherit" | "disabled" | "mapping";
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

  const [context, setContext] = createSignal(initial.context);
  const [maxOutput, setMaxOutput] = createSignal(initial.maxOutput);
  const [readsImages, setReadsImages] = createSignal(initial.readsImages);
  const [tools, setTools] = createSignal(initial.tools);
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
      if (hit.thinking && hit.thinking.levels.some((option) => option.level !== "off")) {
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

  function applyCatalogMatch(key: string): void {
    const hit = catalogHits().find((entry) => `${entry.vendor}/${entry.id}` === key);
    if (!hit) return;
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
      if (hit.thinking && hit.thinking.levels.some((option) => option.level !== "off")) {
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
  const patchRow = (level: ThinkingLevel, patch: Partial<{ offered: boolean; api: string }>) =>
    setRows((current) => ({ ...current, [level]: { ...row(level), ...patch } }));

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

  const numberValid = (value: string) => {
    const parsed = Number(value);
    return Number.isInteger(parsed) && parsed > 0;
  };
  // Blank max output means "Auto (provider default)" only when clearing the
  // override actually returns the Model to fallback (unstated) max output.
  // Catalog-backed and discovered Models restore their known cap via Reset.
  const fallbackAutoEligible = () =>
    autoOutput() ||
    (supportsAutoOutput() &&
      customized("max_output") &&
      sourceOf(model(), props.vendor).kind === "fallback");
  const contextValid = () => reset("context_limit") || numberValid(context());
  const outputValid = () =>
    reset("max_output") ||
    (maxOutput().trim() === "" ? fallbackAutoEligible() : numberValid(maxOutput()));
  const thinkingValid = () =>
    reset("thinking") || thinkingMode() !== "mapping" || canSaveMapping(rows(), props.protocol);

  function buildPricing(): { pricing: ModelPricing | null; ok: boolean } {
    if (free()) {
      return {
        pricing: { input: 0, output: 0, cache_read: 0, cache_write: 0 },
        ok: true,
      };
    }
    const input = parseUsdInputToMicroUsd(priceInput());
    const output = parseUsdInputToMicroUsd(priceOutput());
    const cacheReadRaw = cacheRead().trim();
    const cacheWriteRaw = cacheWrite().trim();
    const read = cacheReadRaw === "" ? null : parseUsdInputToMicroUsd(cacheReadRaw);
    const write = cacheWriteRaw === "" ? null : parseUsdInputToMicroUsd(cacheWriteRaw);
    if (input === null || output === null) return { pricing: null, ok: false };
    if (cacheReadRaw !== "" && read === null) return { pricing: null, ok: false };
    if (cacheWriteRaw !== "" && write === null) return { pricing: null, ok: false };
    // The dialog edits the four headline rates; every other part of the
    // Model's price schedule (reasoning, long-context tiers) stays as it was.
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
  const pricingValid = () => reset("pricing") || pricingUnstated() || buildPricing().ok;

  const resetAll = createMemo(() => resets().size > 0);
  const saveDisabled = () =>
    props.busy || !contextValid() || !outputValid() || !thinkingValid() || !pricingValid();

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

  async function save() {
    if (saveDisabled()) return;
    const cleared: ModelOverrideField[] = [...resets()];
    const stated: ModelOverrides = {};
    const applied = catalogApplied();
    if (!reset("context_limit") && (applied || Number(context()) !== model().context_limit)) {
      stated.context_limit = Number(context());
    }
    if (!reset("max_output")) {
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
    if (!reset("reads_images") && (applied || readsImages() !== model().reads_images)) {
      stated.reads_images = readsImages();
    }
    if (!reset("tools") && (applied || tools() !== model().tools)) stated.tools = tools();
    if (hasThinkingField() && !reset("thinking") && (applied || thinkingChanged())) {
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
    const unique = [...new Set(cleared)];
    if (unique.length > 0) {
      const clearedOk = await props.onReset(model().id, unique);
      if (!clearedOk) return;
    }
    if (Object.keys(stated).length > 0) {
      const saved = await props.onSet(model().id, stated);
      if (!saved) return;
    }
    props.onClose();
  }

  const [armedRestore, setArmedRestore] = createSignal(false);

  async function restoreAll() {
    if (props.busy) return;
    if (await props.onReset(model().id, [])) {
      setArmedRestore(false);
      props.onClose();
    }
  }

  const field = (name: ModelOverrideField) => (
    <Show when={customized(name) && !reset(name)}>
      <span class="model-config__stated">{t("settings.models.config.customized")}</span>
    </Show>
  );

  // The visible word stays the action; the accessible name says which field
  // and Model it resets, so several rows never share one name.
  const resetButton = (name: ModelOverrideField, label: string) => (
    <Show when={customized(name)}>
      <Button
        variant="ghost"
        size="sm"
        class="model-config__reset"
        ariaPressed={reset(name)}
        ariaLabel={t("model.field.resetFor", {
          field: label,
          name: model().display_name ?? model().name,
        })}
        disabled={props.busy}
        onClick={() => toggleReset(name)}
      >
        <Icon name="repeat" size="sm" />
        {t("settings.models.config.resetField")}
      </Button>
    </Show>
  );

  return (
    <form
      class="model-config"
      aria-busy={props.busy ? "true" : "false"}
      onSubmit={(event) => {
        event.preventDefault();
        void save();
      }}
    >
      <Show when={model().display_name && model().display_name !== model().name}>
        <p class="model-config__subtitle mono">{model().name}</p>
      </Show>
      <p class="caption">{t("settings.models.config.description")}</p>
      <Show when={fallbackMetadata()}>
        <p class="caption model-config__fallback">{t("settings.models.config.fallbackHint")}</p>
      </Show>

      <Show when={showCatalogFill()}>
        <div class="model-config__catalog-fill">
          <div class="field">
            <span class="field__label">{t("settings.models.config.catalogFill")}</span>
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
              disabled={props.busy}
              onQueryChange={queryCatalog}
              onChange={applyCatalogMatch}
              maxWidth={440}
            />
            <span class="field__hint">
              {appliedCatalogName()
                ? t("settings.models.config.catalogFill.applied", {
                    name: appliedCatalogName() as string,
                  })
                : t("settings.models.config.catalogFill.hint")}
            </span>
          </div>
        </div>
      </Show>

      <section class="model-config__section" aria-label={t("settings.models.config.specs")}>
        <h3 class="model-config__heading">{t("settings.models.config.specs")}</h3>
        <div class="model-config__grid">
          <div class="model-config__field">
            <label class="field" for="model-context-limit">
              <span class="field__label">
                {t("setup.contextLimit")}
                {field("context_limit")}
              </span>
              <Input
                id="model-context-limit"
                class="mono"
                name="model_context_limit"
                inputmode="numeric"
                value={reset("context_limit") ? "" : context()}
                ariaInvalid={!contextValid()}
                disabled={props.busy || reset("context_limit")}
                onInput={(event) => setContext(event.currentTarget.value)}
              />
            </label>
            <Show when={!reset("context_limit")}>
              <span class="model-config__presets">
                <For each={CONTEXT_PRESETS}>
                  {(preset) => (
                    <button
                      class="model-config__preset"
                      type="button"
                      disabled={props.busy}
                      onClick={() => setContext(String(preset))}
                    >
                      {tokenLabel(preset)}
                    </button>
                  )}
                </For>
              </span>
            </Show>
            {resetButton("context_limit", t("model.field.context_limit"))}
          </div>
          <div class="model-config__field">
            <label class="field" for="model-max-output">
              <span class="field__label">
                {t("setup.maxOutput")}
                {field("max_output")}
              </span>
              <Input
                id="model-max-output"
                class="mono"
                name="model_max_output"
                inputmode="numeric"
                placeholder={
                  fallbackAutoEligible() ? t("settings.models.config.maxOutput.auto") : undefined
                }
                value={reset("max_output") ? "" : maxOutput()}
                ariaInvalid={!outputValid()}
                disabled={props.busy || reset("max_output")}
                onInput={(event) => setMaxOutput(event.currentTarget.value)}
              />
            </label>
            <Show when={!reset("max_output")}>
              <span class="model-config__presets">
                <Show when={fallbackAutoEligible()}>
                  <button
                    class="model-config__preset"
                    type="button"
                    disabled={props.busy}
                    onClick={() => setMaxOutput("")}
                  >
                    {t("settings.models.config.maxOutput.autoPreset")}
                  </button>
                </Show>
                <For each={MAX_OUTPUT_PRESETS}>
                  {(preset) => (
                    <button
                      class="model-config__preset"
                      type="button"
                      disabled={props.busy}
                      onClick={() => setMaxOutput(String(preset.value))}
                    >
                      {preset.label}
                    </button>
                  )}
                </For>
              </span>
            </Show>
            <Show
              when={fallbackAutoEligible() && maxOutput().trim() === "" && !reset("max_output")}
            >
              <span class="field__hint">{t("settings.models.config.maxOutput.autoHint")}</span>
            </Show>
            {resetButton("max_output", t("model.field.max_output"))}
          </div>
        </div>
        <Show when={!contextValid()}>
          <p class="field__error" role="alert">
            {t("settings.models.config.numberInvalid")}
          </p>
        </Show>
        <Show when={!outputValid()}>
          <p class="field__error" role="alert">
            {t("settings.models.config.numberInvalid")}
          </p>
        </Show>
      </section>

      <section class="model-config__section" aria-label={t("settings.models.config.capabilities")}>
        <h3 class="model-config__heading">{t("settings.models.config.capabilities")}</h3>
        <Checkbox
          class="model-config__check"
          name="model_reads_images"
          checked={reset("reads_images") ? false : readsImages()}
          disabled={props.busy || reset("reads_images")}
          onChange={setReadsImages}
        >
          <span>{t("bot.model.readsImages")}</span>
          {field("reads_images")}
        </Checkbox>
        {resetButton("reads_images", t("model.field.reads_images"))}
        <Checkbox
          class="model-config__check"
          name="model_tools"
          checked={reset("tools") ? false : tools()}
          disabled={props.busy || reset("tools") || model().is_default}
          onChange={setTools}
        >
          <span>{t("bot.model.callsTools")}</span>
          {field("tools")}
        </Checkbox>
        {resetButton("tools", t("model.field.tools"))}
        <Show when={model().is_default}>
          <p class="field__hint field__hint--warn">{t("model.metadata.defaultTools")}</p>
        </Show>
      </section>

      <Show when={hasThinkingField()}>
        <section class="model-config__section" aria-label={t("settings.models.config.thinking")}>
          <h3 class="model-config__heading">{t("settings.models.config.thinking")}</h3>
          <SegmentedControl<ThinkingMode>
            class="model-config__mode"
            label={t("settings.models.config.thinking")}
            value={thinkingMode()}
            disabled={props.busy || reset("thinking")}
            items={[
              { value: "inherit", label: t("settings.models.config.thinking.inherit") },
              { value: "disabled", label: t("level.off") },
              { value: "mapping", label: t("settings.models.config.thinking.mapping") },
            ]}
            onChange={setThinkingMode}
          />
          <Show when={thinkingMode() === "inherit" && !reset("thinking")}>
            <p class="field__hint">{t("settings.models.config.thinking.inheritHint")}</p>
          </Show>
          <Show when={reset("thinking")}>
            <p class="field__hint">{t("settings.models.config.willReset")}</p>
          </Show>
          <Show when={thinkingMode() === "mapping" && !reset("thinking")}>
            <div class="model-config__levels">
              <For each={THINKING_LEVELS}>
                {(level) => (
                  <div class="model-config__level">
                    <Checkbox
                      name={`thinking_offered_${level}`}
                      checked={row(level).offered}
                      disabled={props.busy}
                      onChange={(offered) => patchRow(level, { offered })}
                    >
                      <span>{t(`level.${level}`)}</span>
                    </Checkbox>
                    <Input
                      class="mono"
                      name={`thinking_api_${level}`}
                      value={level === "off" ? t("settings.models.thinking.off") : row(level).api}
                      placeholder={t("settings.models.thinking.value")}
                      ariaLabel={t("settings.models.thinking.valueFor", {
                        level: t(`level.${level}`),
                      })}
                      disabled={props.busy || level === "off" || !row(level).offered}
                      onInput={(event) => patchRow(level, { api: event.currentTarget.value })}
                    />
                  </div>
                )}
              </For>
              <Show when={!canSaveMapping(rows(), props.protocol)}>
                <p class="field__error" role="alert">
                  {t("settings.models.config.thinkingInvalid")}
                </p>
              </Show>
            </div>
          </Show>
          {resetButton("thinking", t("model.field.thinking"))}
        </section>
      </Show>

      <section class="model-config__section" aria-label={t("settings.models.pricing.title")}>
        <h3 class="model-config__heading">{t("settings.models.pricing.title")}</h3>
        <p class="caption">{t("settings.models.config.pricingHint")}</p>
        <Checkbox
          class="model-config__check"
          name="model_pricing_free"
          checked={free()}
          disabled={props.busy || reset("pricing")}
          onChange={setFree}
        >
          <span>{t("settings.models.pricing.free")}</span>
          {field("pricing")}
        </Checkbox>
        <Show when={!free() && !reset("pricing")}>
          <div class="model-config__grid">
            <label class="field" for="model-pricing-input">
              <span class="field__label">{t("settings.models.pricing.input")}</span>
              <Input
                id="model-pricing-input"
                class="mono"
                name="model_pricing_input"
                inputmode="decimal"
                placeholder="0.00"
                value={priceInput()}
                disabled={props.busy}
                onInput={(event) => setPriceInput(event.currentTarget.value)}
              />
            </label>
            <label class="field" for="model-pricing-output">
              <span class="field__label">{t("settings.models.pricing.output")}</span>
              <Input
                id="model-pricing-output"
                class="mono"
                name="model_pricing_output"
                inputmode="decimal"
                placeholder="0.00"
                value={priceOutput()}
                disabled={props.busy}
                onInput={(event) => setPriceOutput(event.currentTarget.value)}
              />
            </label>
          </div>
          <Show when={!pricingValid()}>
            <p class="field__error" role="alert">
              {t("settings.models.pricing.invalid")}
            </p>
          </Show>
          <Button
            variant="ghost"
            size="sm"
            class="model-config__disclosure"
            ariaExpanded={showCache()}
            disabled={props.busy}
            onClick={() => setShowCache(!showCache())}
          >
            <Icon name={showCache() ? "chevron-up" : "chevron-down"} size="sm" />
            {t("settings.models.pricing.advanced")}
          </Button>
          <Show when={showCache()}>
            <div class="model-config__grid">
              <label class="field" for="model-pricing-cache-read">
                <span class="field__label">{t("settings.models.pricing.cacheRead")}</span>
                <Input
                  id="model-pricing-cache-read"
                  class="mono"
                  name="model_pricing_cache_read"
                  inputmode="decimal"
                  placeholder="0.00"
                  value={cacheRead()}
                  disabled={props.busy}
                  onInput={(event) => setCacheRead(event.currentTarget.value)}
                />
              </label>
              <label class="field" for="model-pricing-cache-write">
                <span class="field__label">{t("settings.models.pricing.cacheWrite")}</span>
                <Input
                  id="model-pricing-cache-write"
                  class="mono"
                  name="model_pricing_cache_write"
                  inputmode="decimal"
                  placeholder="0.00"
                  value={cacheWrite()}
                  disabled={props.busy}
                  onInput={(event) => setCacheWrite(event.currentTarget.value)}
                />
              </label>
            </div>
          </Show>
        </Show>
        {resetButton("pricing", t("model.field.pricing"))}
      </section>

      <Show
        when={
          !resetAll() &&
          (hasOverrides(model().overrides) || sourceOf(model(), props.vendor).kind === "legacy")
        }
      >
        <div class="model-config__restore">
          <InlineConfirm
            armed={armedRestore()}
            tone="neutral"
            label={t("model.metadata.restoreAll")}
            confirmLabel={t("model.metadata.restoreAll")}
            hint={t("model.metadata.restoreAll.hint")}
            disabled={props.busy}
            onArm={() => setArmedRestore(true)}
            onCancel={() => setArmedRestore(false)}
            onConfirm={restoreAll}
          />
        </div>
      </Show>
      <footer class="model-config__foot">
        <Button variant="quiet" disabled={props.busy} onClick={() => props.onClose()}>
          {t("common.cancel")}
        </Button>
        <Button variant="primary" type="submit" disabled={saveDisabled()}>
          {t("settings.models.config.save")}
        </Button>
      </footer>
    </form>
  );
}
