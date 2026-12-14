//! Shared Operator Hosted Compute rate and pause card.

import { createEffect, createSignal, Show, untrack } from "solid-js";
import { t } from "@/shared/i18n";
import { formatHourlyRate, microUsdToInput, parseUsdInputToMicroUsd } from "@/shared/lib/usage";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import StatePill from "@/shared/ui/StatePill";

export interface HostedComputeCardProps {
  rateMicroUsdPerHour: number;
  paused: boolean;
  busy: boolean;
  armedPause: boolean;
  onSaveRate: (microUsdPerHour: number) => Promise<boolean>;
  onTogglePause: () => Promise<void>;
  onCancelPause: () => void;
}

export default function HostedComputeCard(props: HostedComputeCardProps) {
  const [computeInput, setComputeInput] = createSignal(
    microUsdToInput(untrack(() => props.rateMicroUsdPerHour)),
  );
  const [computeError, setComputeError] = createSignal<string | null>(null);

  createEffect(
    () => props.rateMicroUsdPerHour,
    (value) => {
      setComputeInput(microUsdToInput(value));
    },
  );

  const currentRateLabel = () =>
    props.rateMicroUsdPerHour > 0
      ? formatHourlyRate(props.rateMicroUsdPerHour)
      : t("console.admin.compute.free");

  async function saveComputeRate(event: SubmitEvent) {
    event.preventDefault();
    setComputeError(null);
    const parsed = parseUsdInputToMicroUsd(computeInput());
    if (parsed === null || parsed > 1_000_000_000) {
      setComputeError(t("console.admin.compute.invalidRate"));
      return;
    }
    await props.onSaveRate(parsed);
  }

  return (
    <form class="host__card host__compute" onSubmit={(event) => void saveComputeRate(event)}>
      <h3 class="host__compute-title">{t("console.admin.compute.title")}</h3>
      <div class="host__compute-row">
        <label class="field">
          <span class="field__label">{t("console.admin.compute.rate")}</span>
          <input
            class="input host__num"
            type="text"
            name="hosted_compute_rate_usd"
            inputmode="decimal"
            value={computeInput()}
            disabled={props.busy}
            onInput={(event) => setComputeInput(event.currentTarget.value)}
          />
        </label>
        <button class="btn btn--primary" type="submit" disabled={props.busy}>
          {t("common.save")}
        </button>
      </div>
      <p class="host__muted">{t("console.admin.compute.hint")}</p>
      <Show when={computeError()}>
        {(message) => (
          <p class="field__error" role="alert">
            {message()}
          </p>
        )}
      </Show>
      <p class="host__muted">{t("console.admin.compute.current", { rate: currentRateLabel() })}</p>
      <div class="host__billing-status">
        <StatePill
          class="host__status"
          state={props.paused ? "attention" : "connected"}
          label={t(props.paused ? "console.admin.compute.paused" : "console.admin.compute.active")}
        />
        <InlineConfirm
          armed={props.armedPause}
          label={t(props.paused ? "console.admin.compute.resume" : "console.admin.compute.pause")}
          confirmLabel={t(
            props.paused
              ? "console.admin.compute.resume_armed"
              : "console.admin.compute.pause_armed",
          )}
          hint={t(
            props.paused ? "console.admin.compute.resume_hint" : "console.admin.compute.pause_hint",
          )}
          tone={props.paused ? "neutral" : "danger"}
          disabled={props.busy}
          onArm={() => void props.onTogglePause()}
          onCancel={props.onCancelPause}
          onConfirm={() => props.onTogglePause()}
        />
      </div>
    </form>
  );
}
