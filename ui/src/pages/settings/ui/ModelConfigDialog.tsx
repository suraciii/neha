// One Model's configuration, on one screen: its specs, its capabilities, its
// thinking levels, and its pricing. Every field shows the value the Model
// resolves to; a field the Admin has already stated says so. Save compares the
// form with what the Model held and sends one sparse set of overrides, so an
// untouched field keeps inheriting.
import { createMemo, createSignal, For, Show } from "solid-js";
import type {
  Model,
  ModelOverrideField,
  ModelOverrides,
  ModelPricing,
  ProviderProtocol,
  ThinkingLevel,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { hasOverrides, sourceOf } from "@/shared/lib/domain";
import {
  canSaveMapping,
  rowsFromThinking,
  THINKING_LEVELS,
  type ThinkingRows,
  thinkingOverrideFromRows,
} from "@/shared/lib/modelThinking";
import { microUsdToInput, parseUsdInputToMicroUsd, pricingIsFree } from "@/shared/lib/usage";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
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
}

const CONTEXT_PRESETS = [128_000, 200_000, 1_000_000];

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

  const [context, setContext] = createSignal(String(model().context_limit));
  const [maxOutput, setMaxOutput] = createSignal(String(model().max_output));
  const [readsImages, setReadsImages] = createSignal(model().reads_images);
  const [tools, setTools] = createSignal(model().tools);

  const hasThinkingField = () => "thinking" in model();
  type ThinkingMode = "inherit" | "disabled" | "mapping";
  const initialMode = (): ThinkingMode => {
    const override = model().overrides?.thinking;
    if (override?.mode === "disabled") return "disabled";
    if (override?.mode === "mapping") return "mapping";
    return "inherit";
  };
  const [thinkingMode, setThinkingMode] = createSignal<ThinkingMode>(initialMode());
  const statedThinking = model().overrides?.thinking ?? null;
  const [rows, setRows] = createSignal<ThinkingRows>(
    statedThinking !== null && statedThinking.mode === "mapping"
      ? rowsFromThinking(statedThinking)
      : rowsFromThinking(model().thinking),
  );
  const row = (level: ThinkingLevel) => rows()[level] ?? { offered: false, api: "" };
  const patchRow = (level: ThinkingLevel, patch: Partial<{ offered: boolean; api: string }>) =>
    setRows((current) => ({ ...current, [level]: { ...row(level), ...patch } }));

  const pricing = () => model().pricing;
  const [free, setFree] = createSignal(pricingIsFree(pricing()));
  const [priceInput, setPriceInput] = createSignal(
    pricing() ? microUsdToInput(pricing()?.input) : "",
  );
  const [priceOutput, setPriceOutput] = createSignal(
    pricing() ? microUsdToInput(pricing()?.output) : "",
  );
  const [cacheRead, setCacheRead] = createSignal(
    pricing()?.cache_read != null ? microUsdToInput(pricing()?.cache_read) : "",
  );
  const [cacheWrite, setCacheWrite] = createSignal(
    pricing()?.cache_write != null ? microUsdToInput(pricing()?.cache_write) : "",
  );
  const [showCache, setShowCache] = createSignal(
    pricing()?.cache_read != null || pricing()?.cache_write != null,
  );
  const initialFree = pricingIsFree(pricing());
  const initialPriceInput = pricing() ? microUsdToInput(pricing()?.input) : "";
  const initialPriceOutput = pricing() ? microUsdToInput(pricing()?.output) : "";
  const initialCacheRead =
    pricing()?.cache_read != null ? microUsdToInput(pricing()?.cache_read) : "";
  const initialCacheWrite =
    pricing()?.cache_write != null ? microUsdToInput(pricing()?.cache_write) : "";
  // Pricing is a many-part value: a form the Admin never touched must not
  // rewrite it, while editing any part states the whole schedule it builds.
  const pricingDirty = () =>
    free() !== initialFree ||
    priceInput() !== initialPriceInput ||
    priceOutput() !== initialPriceOutput ||
    cacheRead() !== initialCacheRead ||
    cacheWrite() !== initialCacheWrite;

  const numberValid = (value: string) => {
    const parsed = Number(value);
    return Number.isInteger(parsed) && parsed > 0;
  };
  const contextValid = () => reset("context_limit") || numberValid(context());
  const outputValid = () => reset("max_output") || numberValid(maxOutput());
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
    if (!reset("context_limit") && Number(context()) !== model().context_limit) {
      stated.context_limit = Number(context());
    }
    if (!reset("max_output") && Number(maxOutput()) !== model().max_output) {
      stated.max_output = Number(maxOutput());
    }
    if (!reset("reads_images") && readsImages() !== model().reads_images) {
      stated.reads_images = readsImages();
    }
    if (!reset("tools") && tools() !== model().tools) stated.tools = tools();
    if (hasThinkingField() && thinkingChanged()) {
      if (thinkingMode() === "inherit") {
        // The Model held an override and the form asks for the inherited
        // levels: clearing the field is the write, not a second override.
        cleared.push("thinking");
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
      <button
        class="btn btn--ghost btn--sm model-config__reset"
        type="button"
        aria-pressed={reset(name) ? "true" : "false"}
        aria-label={t("model.field.resetFor", {
          field: label,
          name: model().display_name ?? model().name,
        })}
        disabled={props.busy}
        onClick={() => toggleReset(name)}
      >
        <Icon name="repeat" size="sm" />
        {t("settings.models.config.resetField")}
      </button>
    </Show>
  );

  return (
    <DialogShell
      title={model().display_name ?? model().name}
      closeLabel={t("common.close")}
      busy={props.busy}
      class="model-config"
      onClose={props.onClose}
      onSubmit={(event) => {
        event.preventDefault();
        void save();
      }}
      footer={{
        cancel: { label: t("common.cancel"), onClick: props.onClose, disabled: props.busy },
        confirm: {
          label: t("settings.models.config.save"),
          disabled: saveDisabled(),
        },
      }}
    >
      <Show when={model().display_name && model().display_name !== model().name}>
        <p class="model-config__subtitle mono">{model().name}</p>
      </Show>
      <p class="caption">{t("settings.models.config.description")}</p>

      <section class="model-config__section" aria-label={t("settings.models.config.specs")}>
        <h3 class="model-config__heading">{t("settings.models.config.specs")}</h3>
        <div class="model-config__grid">
          <div class="model-config__field">
            <label class="field">
              <span class="field__label">
                {t("setup.contextLimit")}
                {field("context_limit")}
              </span>
              <input
                class="input mono"
                name="model_context_limit"
                type="text"
                inputmode="numeric"
                value={reset("context_limit") ? "" : context()}
                aria-invalid={!contextValid() ? "true" : "false"}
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
            <label class="field">
              <span class="field__label">
                {t("setup.maxOutput")}
                {field("max_output")}
              </span>
              <input
                class="input mono"
                name="model_max_output"
                type="text"
                inputmode="numeric"
                value={reset("max_output") ? "" : maxOutput()}
                aria-invalid={!outputValid() ? "true" : "false"}
                disabled={props.busy || reset("max_output")}
                onInput={(event) => setMaxOutput(event.currentTarget.value)}
              />
            </label>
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
        <label class="check model-config__check">
          <input
            type="checkbox"
            name="model_reads_images"
            checked={reset("reads_images") ? false : readsImages()}
            disabled={props.busy || reset("reads_images")}
            onChange={(event) => setReadsImages(event.currentTarget.checked)}
          />
          <span>{t("bot.model.readsImages")}</span>
          {field("reads_images")}
        </label>
        {resetButton("reads_images", t("model.field.reads_images"))}
        <label class="check model-config__check">
          <input
            type="checkbox"
            name="model_tools"
            checked={reset("tools") ? false : tools()}
            disabled={props.busy || reset("tools") || model().is_default}
            onChange={(event) => setTools(event.currentTarget.checked)}
          />
          <span>{t("bot.model.callsTools")}</span>
          {field("tools")}
        </label>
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
                    <label class="check">
                      <input
                        type="checkbox"
                        name={`thinking_offered_${level}`}
                        checked={row(level).offered}
                        disabled={props.busy}
                        onChange={(event) =>
                          patchRow(level, { offered: event.currentTarget.checked })
                        }
                      />
                      <span>{t(`level.${level}`)}</span>
                    </label>
                    <input
                      class="input mono"
                      name={`thinking_api_${level}`}
                      value={level === "off" ? t("settings.models.thinking.off") : row(level).api}
                      placeholder={t("settings.models.thinking.value")}
                      aria-label={t("settings.models.thinking.valueFor", {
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
        <label class="check model-config__check">
          <input
            type="checkbox"
            name="model_pricing_free"
            checked={free()}
            disabled={props.busy || reset("pricing")}
            onChange={(event) => setFree(event.currentTarget.checked)}
          />
          <span>{t("settings.models.pricing.free")}</span>
          {field("pricing")}
        </label>
        <Show when={!free() && !reset("pricing")}>
          <div class="model-config__grid">
            <label class="field">
              <span class="field__label">{t("settings.models.pricing.input")}</span>
              <input
                class="input mono"
                name="model_pricing_input"
                type="text"
                inputmode="decimal"
                placeholder="0.00"
                value={priceInput()}
                disabled={props.busy}
                onInput={(event) => setPriceInput(event.currentTarget.value)}
              />
            </label>
            <label class="field">
              <span class="field__label">{t("settings.models.pricing.output")}</span>
              <input
                class="input mono"
                name="model_pricing_output"
                type="text"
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
          <button
            class="btn btn--ghost btn--sm model-config__disclosure"
            type="button"
            aria-expanded={showCache() ? "true" : "false"}
            disabled={props.busy}
            onClick={() => setShowCache(!showCache())}
          >
            <Icon name={showCache() ? "chevron-up" : "chevron-down"} size="sm" />
            {t("settings.models.pricing.advanced")}
          </button>
          <Show when={showCache()}>
            <div class="model-config__grid">
              <label class="field">
                <span class="field__label">{t("settings.models.pricing.cacheRead")}</span>
                <input
                  class="input mono"
                  name="model_pricing_cache_read"
                  type="text"
                  inputmode="decimal"
                  placeholder="0.00"
                  value={cacheRead()}
                  disabled={props.busy}
                  onInput={(event) => setCacheRead(event.currentTarget.value)}
                />
              </label>
              <label class="field">
                <span class="field__label">{t("settings.models.pricing.cacheWrite")}</span>
                <input
                  class="input mono"
                  name="model_pricing_cache_write"
                  type="text"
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
    </DialogShell>
  );
}
