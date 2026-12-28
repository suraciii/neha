//! Operator card for configuring how built-in USD Catalog reference prices map
//! into Deployment Credits when importing or refreshing Catalog Models.

import { createEffect, createSignal, For, Show, untrack } from "solid-js";
import { t } from "@/shared/i18n";
import {
  DEFAULT_CATALOG_CREDITS_PER_USD,
  formatCreditsRateNumber,
  MILLI_CREDITS_PER_CREDIT,
  parseCatalogCreditsPerUsd,
  scaleMicroUsdToMilliCredits,
} from "@/shared/lib/usage";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import { Field, Input } from "@/shared/ui/Field";
import FilterChip from "@/shared/ui/FilterChip";

export interface AdminCatalogScaleCardProps {
  scale: number;
  hasModels: boolean;
  busy: boolean;
  onSave: (creditsPerUsd: number, resyncCatalogPrices: boolean) => Promise<boolean>;
}

const SCALE_PRESETS = [
  { scale: 720, labelKey: "console.admin.models.scale.presetRmb100" },
  { scale: 7_200, labelKey: "console.admin.models.scale.presetRmb1000" },
  { scale: 100, labelKey: "console.admin.models.scale.presetUsd100" },
  { scale: 1_000, labelKey: "console.admin.models.scale.presetUsd1000" },
] as const;

export default function AdminCatalogScaleCard(props: AdminCatalogScaleCardProps) {
  const initialScale = () => props.scale || DEFAULT_CATALOG_CREDITS_PER_USD;
  const [scaleInput, setScaleInput] = createSignal(String(untrack(initialScale)));
  const [resyncExisting, setResyncExisting] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  createEffect(
    () => props.scale,
    (value) => {
      if (value > 0) setScaleInput(String(value));
    },
  );

  const parsedDraft = () => parseCatalogCreditsPerUsd(scaleInput());
  const previewScale = () => parsedDraft() ?? initialScale();

  const oneUsdText = () =>
    formatCreditsRateNumber(scaleMicroUsdToMilliCredits(1_000_000, previewScale()));
  const sampleInText = () =>
    formatCreditsRateNumber(scaleMicroUsdToMilliCredits(3_000_000, previewScale()));
  const sampleOutText = () =>
    formatCreditsRateNumber(scaleMicroUsdToMilliCredits(15_000_000, previewScale()));
  const activeScaleText = () => formatCreditsRateNumber(initialScale() * MILLI_CREDITS_PER_CREDIT);

  function selectPreset(scale: number) {
    setError(null);
    setScaleInput(String(scale));
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    setError(null);
    const parsed = parsedDraft();
    if (parsed === null) {
      setError(t("console.admin.models.scale.invalid"));
      return;
    }
    const ok = await props.onSave(parsed, props.hasModels && resyncExisting());
    if (ok) {
      setResyncExisting(false);
    }
  }

  return (
    <form class="host__card host__compute" onSubmit={(event) => void submit(event)}>
      <h3 class="host__compute-title">{t("console.admin.models.scale.title")}</h3>
      <p class="host__muted">{t("console.admin.models.scale.hint")}</p>
      <fieldset
        class="host__scale-presets"
        aria-label={t("console.admin.models.scale.presetsLabel")}
      >
        <For each={SCALE_PRESETS}>
          {(preset) => (
            <FilterChip
              active={parsedDraft() === preset.scale}
              disabled={props.busy}
              onClick={() => selectPreset(preset.scale)}
            >
              {t(preset.labelKey)}
            </FilterChip>
          )}
        </For>
      </fieldset>
      <div class="host__compute-row">
        <Field label={t("console.admin.models.scale.label")}>
          <Input
            class="host__num"
            type="text"
            name="catalog_credits_per_usd"
            inputmode="numeric"
            value={scaleInput()}
            disabled={props.busy}
            onInput={(event) => {
              setError(null);
              setScaleInput(event.currentTarget.value);
            }}
          />
        </Field>
        <Button variant="primary" type="submit" disabled={props.busy}>
          {t("common.save")}
        </Button>
      </div>
      <p class="host__muted">
        {t("console.admin.models.scale.example", {
          oneUsd: oneUsdText(),
          sampleIn: sampleInText(),
          sampleOut: sampleOutText(),
        })}
      </p>
      <Show when={props.hasModels}>
        <Checkbox
          name="catalog_credits_resync_existing"
          checked={resyncExisting()}
          disabled={props.busy}
          onChange={setResyncExisting}
        >
          <span>{t("console.admin.models.scale.resyncExisting")}</span>
        </Checkbox>
      </Show>
      <Show when={error()}>{(message) => <Banner tone="error">{message()}</Banner>}</Show>
      <p class="host__muted">
        {t("console.admin.models.scale.current", { scale: activeScaleText() })}
      </p>
    </form>
  );
}
