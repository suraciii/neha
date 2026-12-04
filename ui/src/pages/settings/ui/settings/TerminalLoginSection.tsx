import type { Account } from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";
import { t } from "@/shared/i18n";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import CommandSnippet from "../CommandSnippet";
import { roleLabel } from "./labels";
import type { createAccountSectionState } from "./sectionState";

export default function TerminalLoginSection(props: {
  state: ReturnType<typeof createAccountSectionState>;
  account: Account;
  busy: boolean;
  deviceCode: string;
  onDeviceCode: (code: string) => void;
  onApproveDevice: (code: string) => Promise<boolean>;
  onNote: (note: MessageKey | null) => void;
}) {
  const { armedDeviceApprove, setArmedDeviceApprove } = props.state;

  async function approveDevice() {
    if (props.busy || !armedDeviceApprove() || props.deviceCode.trim() === "") return;
    props.onNote(null);
    if (await props.onApproveDevice(props.deviceCode.trim())) {
      setArmedDeviceApprove(false);
      props.onNote("settings.devices.approved");
    }
  }

  return (
    <form
      class="panel__form"
      onSubmit={(event) => {
        event.preventDefault();
        if (props.busy || props.deviceCode.trim() === "") return;
        // Enter follows the same two-step contract as the action: the first
        // submission only arms the consequence. The confirmation button is the
        // only path that writes, so implicit submission cannot bypass its guard.
        setArmedDeviceApprove(true);
      }}
    >
      <h3 class="panel__subtitle">{t("settings.devices.title")}</h3>
      <CommandSnippet
        command={`neha login --server ${location.origin} --device-code`}
        description="settings.devices.commandHint"
      />
      <div class="field-row">
        <label class="field">
          <span class="field__label">{t("settings.devices.code")}</span>
          <input
            class="input mono"
            name="device_code"
            autocomplete="off"
            spellcheck={false}
            maxlength={16}
            disabled={props.busy}
            placeholder={t("settings.devices.placeholder")}
            value={props.deviceCode}
            onInput={(event) => {
              setArmedDeviceApprove(false);
              props.onDeviceCode(event.currentTarget.value);
            }}
          />
        </label>
      </div>
      <div class="panel__foot panel__foot--end">
        <InlineConfirm
          armed={armedDeviceApprove()}
          label={t("settings.devices.action")}
          confirmLabel={props.busy ? t("common.working") : t("settings.devices.confirm")}
          hint={t("settings.devices.confirm.hint", {
            code: props.deviceCode.trim(),
            name: props.account.display_name,
            role: roleLabel(props.account.role),
          })}
          disabled={props.busy || props.deviceCode.trim() === ""}
          working={props.busy}
          onArm={() => setArmedDeviceApprove(true)}
          onCancel={() => setArmedDeviceApprove(false)}
          onConfirm={approveDevice}
        />
      </div>
      <span class="field__hint">{t("settings.devices.warning")}</span>
    </form>
  );
}
