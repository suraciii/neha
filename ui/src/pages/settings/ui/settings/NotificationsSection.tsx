import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import CheckRow from "@/shared/ui/CheckRow";
import type { DevicePushSettingController } from "./DevicePushSetting";
import DevicePushSetting from "./DevicePushSetting";
import type { createNotificationsSectionState } from "./sectionState";
import "./SettingsGroup.css";
import "./NotificationsSection.css";

export default function NotificationsSection(props: {
  state: ReturnType<typeof createNotificationsSectionState>;
  shown: boolean;
  spaceMuted: boolean;
  onSpaceMuted: (muted: boolean) => Promise<boolean>;
  devicePush: DevicePushSettingController;
}) {
  const { busy, setBusy, error, setError } = props.state;

  async function toggleSpaceMute(enabled: boolean) {
    if (busy()) return;
    setBusy(true);
    setError(false);
    const saved = await props.onSpaceMuted(!enabled);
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
            status=""
            disabled={busy()}
            onChange={(enabled) => void toggleSpaceMute(enabled)}
          />
        </div>
        <Show when={error()}>
          <p class="field__error" role="alert">
            {t("notify.error")}
          </p>
        </Show>
        <DevicePushSetting controller={props.devicePush} spaceMuted={props.spaceMuted} />
      </section>
    </Show>
  );
}
