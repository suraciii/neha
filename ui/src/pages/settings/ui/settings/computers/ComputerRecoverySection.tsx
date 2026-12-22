// Recovery for another paired Local Computer that is offline. Its record does
// not tell the desktop app apart from the CLI or name the OS, so opening Neha
// is the plain path and the terminal commands stay behind a disclosure.
import { t } from "@/shared/i18n";
import CommandSnippet from "@/shared/ui/CommandSnippet";
import Disclosure from "@/shared/ui/Disclosure";
import "./ComputerRecoverySection.css";

export default function ComputerRecoverySection(props: { name: string }) {
  return (
    <section class="computer-recovery" aria-labelledby="computer-recovery-title">
      <h3 class="computer-bots__title" id="computer-recovery-title">
        {t("settings.computers.detail.recovery.title", { name: props.name })}
      </h3>
      <p class="computer-policy__hint">{t("settings.computers.detail.recovery.desktop")}</p>
      <Disclosure title={t("settings.computers.detail.recovery.cli")}>
        <div class="computer-recovery__commands">
          <CommandSnippet
            command="neha computer run"
            description="settings.computers.detail.recovery.run"
          />
          <CommandSnippet
            command="neha computer service install"
            description="settings.computers.detail.recovery.service"
          />
        </div>
      </Disclosure>
    </section>
  );
}
