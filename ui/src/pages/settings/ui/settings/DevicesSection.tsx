import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import type { SectionProps } from "./SectionProps";

export default function DevicesSection(
  props: SectionProps & {
    busy: boolean;
    deviceCode: string;
    onDeviceCode: (code: string) => void;
    onApproveDevice: (code: string) => Promise<boolean>;
  },
) {
  async function approveDevice() {
    if (props.busy || props.deviceCode.trim() === "") return;
    props.onNote(null);
    if (await props.onApproveDevice(props.deviceCode.trim())) {
      props.onNote("settings.devices.approved");
    }
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section">
        <h2 class="settings-section__title">{t("settings.section.devices")}</h2>
        <p class="panel__note">{t("settings.devices.hint")}</p>
        <form
          class="panel__form"
          onSubmit={(event) => {
            event.preventDefault();
            void approveDevice();
          }}
        >
          <div class="field-row">
            <label class="field">
              <span class="field__label">{t("settings.devices.code")}</span>
              <input
                class="input mono"
                name="device_code"
                autocomplete="off"
                spellcheck={false}
                maxlength={16}
                placeholder={t("settings.devices.placeholder")}
                value={props.deviceCode}
                onInput={(event) => props.onDeviceCode(event.currentTarget.value)}
              />
            </label>
          </div>
          <div class="panel__foot panel__foot--end">
            <button
              class="btn btn--primary"
              type="submit"
              disabled={props.busy || props.deviceCode.trim() === ""}
            >
              {props.busy ? t("settings.devices.approving") : t("settings.devices.action")}
              <Icon name="arrow-right" size="sm" />
            </button>
          </div>
          <span class="field__hint">{t("settings.devices.warning")}</span>
        </form>
      </section>
    </Show>
  );
}
