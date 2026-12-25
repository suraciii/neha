//! Shared Operator Hosted Compute rate and pause card.

import { createEffect, createSignal, Show, untrack } from "solid-js";
import { t } from "@/shared/i18n";
import {
  formatCreditsHourlyRate,
  formatHourlyRate,
  microUsdToInput,
  milliCreditsToInput,
  parseCreditsInputToMilli,
  parseUsdInputToMicroUsd,
} from "@/shared/lib/usage";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import { Field, Input } from "@/shared/ui/Field";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import StatePill from "@/shared/ui/StatePill";

export interface HostedComputeCardProps {
  rateMicroUsdPerHour: number;
  /** Multi-Space Hosted bills in Credits/hr; single-Space Hosted bills in USD/hr. */
  unit?: "credits" | "usd";
  paused: boolean;
  busy: boolean;
  armedPause: boolean;
  onSaveRate: (microUsdPerHour: number) => Promise<boolean>;
  onTogglePause: () => Promise<void>;
  onCancelPause: () => void;
}

export default function HostedComputeCard(props: HostedComputeCardProps) {
  const isCredits = () => props.unit !== "usd";
  const toInput = (value: number) =>
    isCredits() ? milliCreditsToInput(value) : microUsdToInput(value);

  const [computeInput, setComputeInput] = createSignal(
    untrack(() => toInput(props.rateMicroUsdPerHour)),
  );
  const [computeError, setComputeError] = createSignal<string | null>(null);

  createEffect(
    () => [props.rateMicroUsdPerHour, props.unit] as const,
    ([value]) => {
      setComputeInput(toInput(value));
    },
  );

  const currentRateLabel = () => {
    if (props.rateMicroUsdPerHour <= 0) {
      return t(isCredits() ? "console.admin.compute.freeCredits" : "console.admin.compute.free");
    }
    return isCredits()
      ? formatCreditsHourlyRate(props.rateMicroUsdPerHour)
      : formatHourlyRate(props.rateMicroUsdPerHour);
  };

  async function saveComputeRate(event: SubmitEvent) {
    event.preventDefault();
    setComputeError(null);
    const parsed = isCredits()
      ? parseCreditsInputToMilli(computeInput())
      : parseUsdInputToMicroUsd(computeInput());
    if (parsed === null || parsed > 1_000_000_000) {
      setComputeError(
        t(
          isCredits()
            ? "console.admin.compute.invalidRateCredits"
            : "console.admin.compute.invalidRate",
        ),
      );
      return;
    }
    await props.onSaveRate(parsed);
  }

  return (
    <form class="host__card host__compute" onSubmit={(event) => void saveComputeRate(event)}>
      <h3 class="host__compute-title">{t("console.admin.compute.title")}</h3>
      <div class="host__compute-row">
        <Field
          label={t(
            isCredits() ? "console.admin.compute.rateCredits" : "console.admin.compute.rate",
          )}
        >
          <Input
            class="host__num"
            type="text"
            name="hosted_compute_rate_usd"
            inputmode="decimal"
            value={computeInput()}
            disabled={props.busy}
            onInput={(event) => setComputeInput(event.currentTarget.value)}
          />
        </Field>
        <Button variant="primary" type="submit" disabled={props.busy}>
          {t("common.save")}
        </Button>
      </div>
      <p class="host__muted">
        {t(isCredits() ? "console.admin.compute.hintCredits" : "console.admin.compute.hint")}
      </p>
      <Show when={computeError()}>{(message) => <Banner tone="error">{message()}</Banner>}</Show>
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
