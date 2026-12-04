import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import CheckRow from "@/shared/ui/CheckRow";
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
          <CheckRow
            label={t("notify.space.label")}
            note={t("notify.space.note")}
            name="space_notifications"
            checked={!props.spaceMuted}
            status={props.spaceMuted ? t("notify.scope.muted") : t("notify.scope.on")}
            disabled={busy()}
            onChange={() => void toggleSpaceMute()}
          />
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
