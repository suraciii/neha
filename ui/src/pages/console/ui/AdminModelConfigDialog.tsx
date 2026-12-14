//! The Operator's one-screen editor for a Deployment Model: its specs, its
//! capabilities, and its price schedule. Saving writes every field at once; an
//! unchanged price schedule is omitted so the hidden tier and reasoning rates
//! survive, and an edited pair preserves them.

import { createSignal, Show } from "solid-js";
import type { ModelPricing } from "@/shared/api";
import { t } from "@/shared/i18n";
import { microUsdToInput, parseUsdInputToMicroUsd } from "@/shared/lib/usage";
import DialogShell from "@/shared/ui/DialogShell";
import type { AdminModelView, AdminUpdateModelInput } from "../model/hostTypes";

interface AdminModelConfigDialogProps {
  model: AdminModelView;
  busy: boolean;
  onClose: () => void;
  onSave: (modelId: string, patch: AdminUpdateModelInput) => Promise<boolean>;
}

function positiveInteger(raw: string): boolean {
  const value = Number(raw);
  return Number.isInteger(value) && value > 0;
}

function priceText(microUsd: number | null | undefined): string {
  return microUsd == null ? "" : microUsdToInput(microUsd);
}

export default function AdminModelConfigDialog(props: AdminModelConfigDialogProps) {
  const [contextLimit, setContextLimit] = createSignal(String(props.model.context_limit));
  const [maxOutput, setMaxOutput] = createSignal(String(props.model.max_output));
  const [readsImages, setReadsImages] = createSignal(props.model.reads_images);
  const [tools, setTools] = createSignal(props.model.tools);
  const [priceInput, setPriceInput] = createSignal(priceText(props.model.pricing?.input));
  const [priceOutput, setPriceOutput] = createSignal(priceText(props.model.pricing?.output));
  const [priceCacheRead, setPriceCacheRead] = createSignal(
    priceText(props.model.pricing?.cache_read),
  );
  const [priceCacheWrite, setPriceCacheWrite] = createSignal(
    priceText(props.model.pricing?.cache_write),
  );
  const [error, setError] = createSignal<string | null>(null);

  const contextValid = () => positiveInteger(contextLimit());
  const outputValid = () => positiveInteger(maxOutput());

  // An untouched schedule is omitted from the PATCH: the Model may carry a
  // tier or reasoning rate the dialog does not show, and those must survive a
  // spec edit. Empty headline rates keep the current schedule; a stated pair
  // needs both, and a stated `$0` is a real free rate.
  function buildPricing(): {
    ok: boolean;
    pricing: ModelPricing | null;
    dirty: boolean;
  } {
    const initial = props.model.pricing;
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
    const input = parseUsdInputToMicroUsd(inputRaw);
    const output = parseUsdInputToMicroUsd(outputRaw);
    if (input === null || output === null) {
      return { ok: false, pricing: initial, dirty: false };
    }
    const pricing: ModelPricing = { ...(initial ?? {}), input, output };
    if (cacheReadRaw !== "") {
      const cacheRead = parseUsdInputToMicroUsd(cacheReadRaw);
      if (cacheRead === null) return { ok: false, pricing: initial, dirty: false };
      pricing.cache_read = cacheRead;
    } else {
      delete pricing.cache_read;
    }
    if (cacheWriteRaw !== "") {
      const cacheWrite = parseUsdInputToMicroUsd(cacheWriteRaw);
      if (cacheWrite === null) return { ok: false, pricing: initial, dirty: false };
      pricing.cache_write = cacheWrite;
    } else {
      delete pricing.cache_write;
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
    const patch: AdminUpdateModelInput = {
      context_limit: Number(contextLimit()),
      max_output: Number(maxOutput()),
      reads_images: readsImages(),
      tools: tools(),
    };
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

        <div class="host__billing-grid">
          <label class="field">
            <span class="field__label">{t("setup.contextLimit")}</span>
            <input
              class="input mono"
              type="text"
              inputmode="numeric"
              name="admin_model_context_limit"
              value={contextLimit()}
              aria-invalid={!contextValid() ? "true" : "false"}
              disabled={props.busy}
              onInput={(event) => setContextLimit(event.currentTarget.value)}
            />
          </label>
          <label class="field">
            <span class="field__label">{t("setup.maxOutput")}</span>
            <input
              class="input mono"
              type="text"
              inputmode="numeric"
              name="admin_model_max_output"
              value={maxOutput()}
              aria-invalid={!outputValid() ? "true" : "false"}
              disabled={props.busy}
              onInput={(event) => setMaxOutput(event.currentTarget.value)}
            />
          </label>
        </div>
        <Show when={!contextValid() || !outputValid()}>
          <p class="field__error" role="alert">
            {t("console.admin.models.numberInvalid")}
          </p>
        </Show>

        <label class="check">
          <input
            type="checkbox"
            name="admin_model_reads_images"
            checked={readsImages()}
            disabled={props.busy}
            onChange={(event) => setReadsImages(event.currentTarget.checked)}
          />
          <span>{t("bot.model.readsImages")}</span>
        </label>
        <label class="check">
          <input
            type="checkbox"
            name="admin_model_tools"
            checked={tools()}
            disabled={props.busy}
            onChange={(event) => setTools(event.currentTarget.checked)}
          />
          <span>{t("bot.model.callsTools")}</span>
        </label>

        <section class="host__billing-form" aria-label={t("settings.models.pricing.title")}>
          <h3>{t("settings.models.pricing.title")}</h3>
          <div class="host__billing-grid">
            <label class="field">
              <span class="field__label">{t("settings.models.pricing.input")}</span>
              <input
                class="input mono"
                type="text"
                inputmode="decimal"
                name="admin_model_pricing_input"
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
                type="text"
                inputmode="decimal"
                name="admin_model_pricing_output"
                placeholder="0.00"
                value={priceOutput()}
                disabled={props.busy}
                onInput={(event) => setPriceOutput(event.currentTarget.value)}
              />
            </label>
            <label class="field">
              <span class="field__label">{t("settings.models.pricing.cacheRead")}</span>
              <input
                class="input mono"
                type="text"
                inputmode="decimal"
                name="admin_model_pricing_cache_read"
                placeholder="0.00"
                value={priceCacheRead()}
                disabled={props.busy}
                onInput={(event) => setPriceCacheRead(event.currentTarget.value)}
              />
            </label>
            <label class="field">
              <span class="field__label">{t("settings.models.pricing.cacheWrite")}</span>
              <input
                class="input mono"
                type="text"
                inputmode="decimal"
                name="admin_model_pricing_cache_write"
                placeholder="0.00"
                value={priceCacheWrite()}
                disabled={props.busy}
                onInput={(event) => setPriceCacheWrite(event.currentTarget.value)}
              />
            </label>
          </div>
          <Show when={!pricingValid()}>
            <p class="field__error" role="alert">
              {t("settings.models.pricing.invalid")}
            </p>
          </Show>
        </section>

        <Show when={error()}>
          {(message) => (
            <p class="field__error" role="alert">
              {message()}
            </p>
          )}
        </Show>
      </div>
    </DialogShell>
  );
}
