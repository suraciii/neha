//! The Operator's one-screen editor for a Deployment Model: its specs, its
//! capabilities, and its price schedule. Saving writes every field at once; an
//! unchanged price schedule is omitted so the hidden tier and reasoning rates
//! survive, and an edited pair preserves them.

import { createSignal, Show } from "solid-js";
import type { ModelPricing, ProviderProtocol, Thinking, ThinkingLevel } from "@/shared/api";
import { t } from "@/shared/i18n";
import { defaultThinkingApi } from "@/shared/lib/models";
import {
  DEFAULT_CATALOG_CREDITS_PER_USD,
  formatCreditsRateNumber,
  MILLI_CREDITS_PER_CREDIT,
  milliCreditsToInput,
  parseCreditsInputToMilli,
} from "@/shared/lib/usage";
import Banner from "@/shared/ui/Banner";
import Checkbox from "@/shared/ui/Checkbox";
import DialogShell from "@/shared/ui/DialogShell";
import { Field, Input } from "@/shared/ui/Field";
import type { AdminModelView, AdminUpdateModelInput } from "../model/hostTypes";

interface AdminModelConfigDialogProps {
  model: AdminModelView;
  protocol?: ProviderProtocol | string;
  catalogCreditsPerUsd?: number;
  busy: boolean;
  onClose: () => void;
  onSave: (modelId: string, patch: AdminUpdateModelInput) => Promise<boolean>;
}

const STANDARD_THINKING_LEVELS: readonly ThinkingLevel[] = ["low", "medium", "high"];

function buildStandardThinking(protocol: ProviderProtocol | string): Thinking {
  const isAnthropic = protocol === "anthropic_messages";
  return {
    levels: STANDARD_THINKING_LEVELS.map((level) => {
      const raw = defaultThinkingApi(level, protocol);
      return { level, api: isAnthropic ? Number(raw) : raw };
    }),
  };
}

function positiveInteger(raw: string): boolean {
  const value = Number(raw);
  return Number.isInteger(value) && value > 0;
}

function priceText(milliCredits: number | null | undefined): string {
  return milliCredits == null ? "" : milliCreditsToInput(milliCredits);
}

export default function AdminModelConfigDialog(props: AdminModelConfigDialogProps) {
  const [displayName, setDisplayName] = createSignal(props.model.display_name ?? "");
  const [contextLimit, setContextLimit] = createSignal(String(props.model.context_limit));
  const [maxOutput, setMaxOutput] = createSignal(String(props.model.max_output));
  const [readsImages, setReadsImages] = createSignal(props.model.reads_images);
  const [tools, setTools] = createSignal(props.model.tools);
  const initialHasThinking = (props.model.thinking?.levels?.length ?? 0) > 0;
  const [thinkingEnabled, setThinkingEnabled] = createSignal(initialHasThinking);
  const [priceInput, setPriceInput] = createSignal(priceText(props.model.pricing?.input));
  const [priceOutput, setPriceOutput] = createSignal(priceText(props.model.pricing?.output));
  const [priceCacheRead, setPriceCacheRead] = createSignal(
    priceText(props.model.pricing?.cache_read),
  );
  const [priceCacheWrite, setPriceCacheWrite] = createSignal(
    priceText(props.model.pricing?.cache_write),
  );
  const [pricingEdited, setPricingEdited] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  const contextValid = () => positiveInteger(contextLimit());
  const outputValid = () => positiveInteger(maxOutput());

  // An untouched schedule is omitted from the PATCH: the Model may carry a
  // tier or reasoning rate the dialog does not show, and those must survive a
  // spec edit. Empty headline rates keep the current schedule; a stated pair
  // needs both, and a stated `0` is a real free rate.
  function buildPricing(): {
    ok: boolean;
    pricing: ModelPricing | null;
    dirty: boolean;
  } {
    const initial = props.model.pricing;
    if (!pricingEdited()) {
      return { ok: true, pricing: initial, dirty: false };
    }
    const inputRaw = priceInput().trim();
    const outputRaw = priceOutput().trim();
    const cacheReadRaw = priceCacheRead().trim();
    const cacheWriteRaw = priceCacheWrite().trim();
    if (inputRaw === "" && outputRaw === "") {
      return { ok: true, pricing: initial, dirty: false };
    }
    if (inputRaw === "" || outputRaw === "") {
      return { ok: false, pricing: initial, dirty: false };
    }
    const input = parseCreditsInputToMilli(inputRaw);
    const output = parseCreditsInputToMilli(outputRaw);
    if (input === null || output === null) {
      return { ok: false, pricing: initial, dirty: false };
    }
    const pricing: ModelPricing = { ...(initial ?? {}), input, output };
    if (cacheReadRaw !== "") {
      const cacheRead = parseCreditsInputToMilli(cacheReadRaw);
      if (cacheRead === null) return { ok: false, pricing: initial, dirty: false };
      pricing.cache_read = cacheRead;
    } else {
      delete pricing.cache_read;
    }
    if (cacheWriteRaw !== "") {
      const cacheWrite = parseCreditsInputToMilli(cacheWriteRaw);
      if (cacheWrite === null) return { ok: false, pricing: initial, dirty: false };
      pricing.cache_write = cacheWrite;
    } else {
      delete pricing.cache_write;
    }
    if (
      input === 0 &&
      output === 0 &&
      (pricing.cache_read ?? 0) === 0 &&
      (pricing.cache_write ?? 0) === 0
    ) {
      delete pricing.context_over_200k;
      delete pricing.reasoning;
      delete pricing.audio_input_per_minute;
      delete pricing.tts_per_million_chars;
      delete pricing.web_search_per_1k;
    }
    return {
      ok: true,
      pricing,
      dirty: JSON.stringify(pricing) !== JSON.stringify(initial),
    };
  }

  const pricingValid = () => buildPricing().ok;
  const saveDisabled = () => props.busy || !contextValid() || !outputValid() || !pricingValid();

  async function save() {
    if (saveDisabled()) return;
    setError(null);
    const pricing = buildPricing();
    if (!pricing.ok) return;
    const trimmedName = displayName().trim();
    const nextDisplayName = trimmedName === "" ? null : trimmedName;
    const patch: AdminUpdateModelInput = {
      context_limit: Number(contextLimit()),
      max_output: Number(maxOutput()),
      reads_images: readsImages(),
      tools: tools(),
    };
    if (nextDisplayName !== (props.model.display_name ?? null)) {
      patch.display_name = nextDisplayName;
    }
    if (thinkingEnabled() !== initialHasThinking) {
      patch.thinking = thinkingEnabled()
        ? buildStandardThinking(props.protocol ?? "chat_completions")
        : null;
    }
    if (pricing.dirty && pricing.pricing !== null) patch.pricing = pricing.pricing;
    const saved = await props.onSave(props.model.id, patch);
    if (saved) {
      props.onClose();
      return;
    }
    setError(t("console.admin.models.updateFailed"));
  }

  return (
    <DialogShell
      title={props.model.display_name ?? props.model.name}
      closeLabel={t("common.close")}
      busy={props.busy}
      onClose={props.onClose}
      onSubmit={(event) => {
        event.preventDefault();
        void save();
      }}
      footer={{
        cancel: { label: t("common.cancel"), onClick: props.onClose, disabled: props.busy },
        confirm: { label: t("common.save"), disabled: saveDisabled() },
      }}
    >
      <div class="host__billing-form">
        <Show
          when={props.model.display_name !== null && props.model.display_name !== props.model.name}
        >
          <p class="host__muted mono">{props.model.name}</p>
        </Show>

        <Field label={t("console.admin.models.displayName")}>
          <Input
            type="text"
            name="admin_model_display_name"
            placeholder={props.model.name}
            value={displayName()}
            disabled={props.busy}
            onInput={(event) => setDisplayName(event.currentTarget.value)}
          />
        </Field>

        <div class="host__billing-grid">
          <Field label={t("setup.contextLimit")}>
            <Input
              class="mono"
              type="text"
              inputmode="numeric"
              name="admin_model_context_limit"
              value={contextLimit()}
              ariaInvalid={!contextValid()}
              disabled={props.busy}
              onInput={(event) => setContextLimit(event.currentTarget.value)}
            />
          </Field>
          <Field label={t("setup.maxOutput")}>
            <Input
              class="mono"
              type="text"
              inputmode="numeric"
              name="admin_model_max_output"
              value={maxOutput()}
              ariaInvalid={!outputValid()}
              disabled={props.busy}
              onInput={(event) => setMaxOutput(event.currentTarget.value)}
            />
          </Field>
        </div>
        <Show when={!contextValid() || !outputValid()}>
          <p class="field__error" role="alert">
            {t("console.admin.models.numberInvalid")}
          </p>
        </Show>

        <Checkbox
          name="admin_model_reads_images"
          checked={readsImages()}
          disabled={props.busy}
          onChange={setReadsImages}
        >
          <span>{t("bot.model.readsImages")}</span>
        </Checkbox>
        <Checkbox
          name="admin_model_tools"
          checked={tools()}
          disabled={props.busy}
          onChange={setTools}
        >
          <span>{t("bot.model.callsTools")}</span>
        </Checkbox>
        <Checkbox
          name="admin_model_thinking"
          checked={thinkingEnabled()}
          disabled={props.busy}
          onChange={setThinkingEnabled}
        >
          <span>{t("console.admin.models.thinkingSupported")}</span>
        </Checkbox>

        <section class="host__billing-form" aria-label={t("settings.models.pricing.title")}>
          <h3>{t("settings.models.pricing.title")}</h3>
          <p class="host__muted">
            {t("console.admin.models.pricingUsd", {
              scale: formatCreditsRateNumber(
                (props.catalogCreditsPerUsd ?? DEFAULT_CATALOG_CREDITS_PER_USD) *
                  MILLI_CREDITS_PER_CREDIT,
              ),
            })}
          </p>
          <div class="host__billing-grid">
            <Field label={t("settings.models.pricing.input")}>
              <Input
                class="mono"
                type="text"
                inputmode="decimal"
                name="admin_model_pricing_input"
                placeholder="0"
                value={priceInput()}
                disabled={props.busy}
                onInput={(event) => {
                  setPricingEdited(true);
                  setPriceInput(event.currentTarget.value);
                }}
              />
            </Field>
            <Field label={t("settings.models.pricing.output")}>
              <Input
                class="mono"
                type="text"
                inputmode="decimal"
                name="admin_model_pricing_output"
                placeholder="0"
                value={priceOutput()}
                disabled={props.busy}
                onInput={(event) => {
                  setPricingEdited(true);
                  setPriceOutput(event.currentTarget.value);
                }}
              />
            </Field>
            <Field label={t("settings.models.pricing.cacheRead")}>
              <Input
                class="mono"
                type="text"
                inputmode="decimal"
                name="admin_model_pricing_cache_read"
                placeholder="0"
                value={priceCacheRead()}
                disabled={props.busy}
                onInput={(event) => {
                  setPricingEdited(true);
                  setPriceCacheRead(event.currentTarget.value);
                }}
              />
            </Field>
            <Field label={t("settings.models.pricing.cacheWrite")}>
              <Input
                class="mono"
                type="text"
                inputmode="decimal"
                name="admin_model_pricing_cache_write"
                placeholder="0"
                value={priceCacheWrite()}
                disabled={props.busy}
                onInput={(event) => {
                  setPricingEdited(true);
                  setPriceCacheWrite(event.currentTarget.value);
                }}
              />
            </Field>
          </div>
          <Show when={!pricingValid()}>
            <p class="field__error" role="alert">
              {t("settings.models.pricing.invalid")}
            </p>
          </Show>
        </section>

        <Show when={error()}>{(message) => <Banner tone="error">{message()}</Banner>}</Show>
      </div>
    </DialogShell>
  );
}
