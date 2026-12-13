import { createSignal, Show } from "solid-js";
import { t } from "@/shared/i18n";
import CommandSnippet from "@/shared/ui/CommandSnippet";

export default function TerminalLoginSection(props: { onEnter: () => void }) {
  // The command is setup, not status: it stays behind one press so the row
  // reads as the way in rather than as a block of shell text.
  const [commandOpen, setCommandOpen] = createSignal(false);
  return (
    <div class="settings-account__device">
      <div class="row">
        <span class="row__text">
          <span class="row__name">{t("settings.devices.title")}</span>
        </span>
        <div class="row__actions">
          <button
            class="btn btn--quiet"
            type="button"
            aria-expanded={commandOpen() ? "true" : "false"}
            aria-controls="settings-device-command"
            onClick={() => setCommandOpen(!commandOpen())}
          >
            {commandOpen()
              ? t("settings.devices.command.hide")
              : t("settings.devices.command.show")}
          </button>
          <button type="button" class="btn btn--quiet" onClick={props.onEnter}>
            {t("settings.devices.enter")}
          </button>
        </div>
      </div>
      <Show when={commandOpen()}>
        <div id="settings-device-command" class="settings-account__device-body">
          <p class="panel__note">{t("settings.devices.commandHint")}</p>
          <CommandSnippet command={`neha login --server ${location.origin} --device-code`} />
        </div>
      </Show>
    </div>
  );
}
