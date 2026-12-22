import { Show } from "solid-js";
import { localSpacePage } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import type { ComputersViewContext } from "./types";

// Both the list and a deep link to Add enter the same native consent flow.
export default function ThisComputerSetup(props: { ctx: ComputersViewContext }) {
  const { pairing, model, props: sectionProps } = props.ctx;
  const { showThisComputerSetup, currentSpaceName } = model;
  const { connecting, connectedHere, connectFailed, connectThisComputer } = pairing;
  return (
    <Show when={showThisComputerSetup()}>
      <section class="computer-setup" aria-labelledby="computer-setup-title">
        <span class="computer-device__icon" aria-hidden="true">
          <Icon name="monitor" size="lg" />
        </span>
        <div class="computer-setup__body">
          <h3 class="computer-setup__title" id="computer-setup-title">
            {t("settings.computers.setup.title")}
          </h3>
          <Show when={!localSpacePage() ? currentSpaceName() : null}>
            {(space) => (
              <p class="computer-setup__space row__meta">
                {t("settings.computers.setup.space", { space: space() })}
              </p>
            )}
          </Show>
          <p class="row__meta">{t("settings.computers.setup.purpose")}</p>
          <Show when={connecting()}>
            <span class="field__hint" role="status">
              {t("settings.computers.connect.confirming")}
            </span>
          </Show>
          <Show when={connectedHere()}>
            <span class="field__hint" role="status">
              {t("settings.computers.connect.done")}
            </span>
          </Show>
          <Show when={connectFailed()}>
            <span class="field__error" role="alert">
              {t("settings.computers.connect.failed")}
            </span>
          </Show>
        </div>
        <Show when={!connectedHere() && !(localSpacePage() && pairing.pairedHereNow())}>
          <Button
            variant="primary"
            class="computer-setup__action"
            disabled={sectionProps.busy || connecting()}
            ariaLabel={
              connecting()
                ? t("settings.computers.connect.working")
                : localSpacePage()
                  ? t("settings.computers.connect.action")
                  : currentSpaceName() === null
                    ? t("settings.computers.setup.add")
                    : t("settings.computers.setup.addTo", {
                        space: currentSpaceName() ?? "",
                      })
            }
            onClick={() => void connectThisComputer()}
          >
            {connecting() ? (
              t("settings.computers.connect.working")
            ) : localSpacePage() ? (
              t("settings.computers.connect.action")
            ) : currentSpaceName() === null ? (
              t("settings.computers.setup.add")
            ) : (
              <>
                <span class="computer-setup__action-full">
                  {t("settings.computers.setup.addTo", {
                    space: currentSpaceName() ?? "",
                  })}
                </span>
                <span class="computer-setup__action-short">
                  {t("settings.computers.setup.add")}
                </span>
              </>
            )}
          </Button>
        </Show>
      </section>
    </Show>
  );
}
