import { createSignal, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import CheckRow from "@/shared/ui/CheckRow";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import type { SettingsReadStatus } from "../../model/store";

// The Space-wide Automations switch. A personal Local Space keeps it on
// Preferences after General folds away; General keeps it for every other Space.
// Both surfaces share this one row and its pause confirmation.
export default function StandingWorkPauseRow(props: {
  standingWorkPaused: boolean;
  loaded: boolean;
  status: SettingsReadStatus;
  canManage: boolean;
  busy: boolean;
  soloLocal?: boolean;
  // The section's Retry, when its policy read failed.
  onRefresh?: () => Promise<void>;
  onStandingWorkPaused: (value: boolean) => Promise<boolean>;
}) {
  const [confirming, setConfirming] = createSignal(false);
  let input: HTMLInputElement | undefined;
  const statusText = () => {
    if (!props.loaded) return props.status === "error" ? "" : t("common.loading");
    return props.standingWorkPaused
      ? t("settings.general.state.paused")
      : t("settings.general.state.running");
  };
  const canWrite = () => props.loaded && props.status === "ready" && props.canManage;
  const confirmLabel = () =>
    t(
      props.soloLocal
        ? "settings.preferences.automations.pauseConfirm"
        : "settings.general.pause.confirm",
    );
  const hint = () =>
    t(
      props.soloLocal
        ? "settings.preferences.automations.pauseHint"
        : "settings.general.pause.hint",
    );

  // Do not let the native thumb report a Space-wide change before confirmation.
  function askPause() {
    if (input) input.checked = true;
    setConfirming(true);
  }

  async function confirmPause() {
    if (props.busy || !props.canManage || props.status !== "ready") return;
    if (await props.onStandingWorkPaused(true)) setConfirming(false);
  }

  return (
    <>
      <CheckRow
        // The record stores a pause flag, but the row reads the positive choice:
        // on means Automations run, off means the Space paused them.
        label={t("bot.standing.title")}
        name="automations_running"
        checked={!props.standingWorkPaused}
        status={statusText()}
        disabled={props.busy}
        inputRef={(element) => {
          input = element;
        }}
        onChange={
          canWrite()
            ? (value) => (value ? void props.onStandingWorkPaused(false) : askPause())
            : undefined
        }
      >
        <InlineConfirm
          armed={confirming()}
          label={confirmLabel()}
          confirmLabel={confirmLabel()}
          hint={hint()}
          tone="neutral"
          hiddenTrigger
          disabled={props.busy}
          onArm={askPause}
          onCancel={() => setConfirming(false)}
          onConfirm={confirmPause}
          fallback={() => input ?? null}
        />
      </CheckRow>
      {/* The error banner sits below the row at full width: inside the row's
          value column it would squeeze the Automations label on a phone. */}
      <Show when={props.status === "error"}>
        <Banner
          tone="error"
          retryLabel={t("common.retry")}
          onRetry={props.onRefresh ? () => void props.onRefresh?.() : undefined}
        >
          {t("settings.read.error")}
        </Banner>
      </Show>
    </>
  );
}
