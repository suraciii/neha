import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import type { DevicePushSettingController } from "./DevicePushSetting";
import DevicePushSetting from "./DevicePushSetting";
import type { createNotificationsSectionState } from "./sectionState";

export default function NotificationsSection(props: {
  state: ReturnType<typeof createNotificationsSectionState>;
  shown: boolean;
  spaceMuted: boolean;
  onSpaceMuted: (muted: boolean) => Promise<boolean>;
  devicePush: DevicePushSettingController;
}) {
  const { busy, setBusy, error, setError } = props.state;

  async function toggleSpaceMute() {
    if (busy()) return;
    setBusy(true);
    setError(false);
    const saved = await props.onSpaceMuted(!props.spaceMuted);
    setBusy(false);
    if (!saved) setError(true);
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section">
        <h2 class="settings-section__title">{t("settings.section.notifications")}</h2>
        <div class="rows">
          <div class="row">
            <span class="row__text">
              <span class="row__name">{t("notify.space.label")}</span>
              <span class="row__meta">{t("notify.space.note")}</span>
            </span>
            <label class="check">
              <input
                type="checkbox"
                name="space_notifications"
                aria-label={t("notify.space.label")}
                checked={!props.spaceMuted}
                disabled={busy()}
                onChange={() => void toggleSpaceMute()}
              />
              <span>{props.spaceMuted ? t("notify.scope.muted") : t("notify.scope.on")}</span>
            </label>
          </div>
        </div>
        <Show when={error()}>
          <p class="field__error" role="alert">
            {t("notify.error")}
          </p>
        </Show>
        <div class="settings-notifications__notes">
          <p class="panel__note">{t("settings.notifications.active.text")}</p>
        </div>
      </section>
      <DevicePushSetting controller={props.devicePush} />
    </Show>
  );
}
