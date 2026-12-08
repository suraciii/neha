import { t } from "@/shared/i18n";
import CommandSnippet from "@/shared/ui/CommandSnippet";

export default function TerminalLoginSection(props: { onEnter: () => void }) {
  return (
    <section class="panel__form">
      <h3 class="panel__subtitle">{t("settings.devices.title")}</h3>
      <CommandSnippet
        command={`neha login --server ${location.origin} --device-code`}
        description="settings.devices.commandHint"
      />
      <div class="panel__foot panel__foot--end">
        <button type="button" class="btn btn--quiet" onClick={props.onEnter}>
          {t("settings.devices.enter")}
        </button>
      </div>
    </section>
  );
}
