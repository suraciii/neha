// The Computers list page: the caller's Computers as one row per machine, the
// This-computer setup card, and the list's loading, error, and empty states.
// The section owns the page flow; the model owns each row's words and state.
import { For, Show } from "solid-js";
import { localSpacePage } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import Icon from "@/shared/ui/Icon";
import { kindOf, sharingOf } from "./presentation";
import type { ComputersViewContext } from "./types";

export default function ComputerListView(props: { ctx: ComputersViewContext }) {
  const ctx = props.ctx;
  const sectionProps = ctx.props;
  const { pairing, model } = ctx;
  const {
    showThisComputerSetup,
    currentSpaceName,
    managed,
    displayName,
    statusTone,
    listStatusText,
    computeSupported,
  } = model;
  const { isThisComputer, connecting, connectedHere, connectFailed, connectThisComputer } = pairing;

  return (
    <>
      <Show when={!sectionProps.onHead}>
        <Button
          variant="quiet"
          class="computers-add-trigger"
          ariaLabel={t("settings.computers.add.title")}
          ref={(element) => ctx.setAddTrigger(element)}
          onClick={() => ctx.openAdd()}
        >
          <Icon name="plus" size="sm" />
          <span class="computers-add-trigger__full">{t("settings.computers.add.title")}</span>
          <span class="computers-add-trigger__short">{t("settings.computers.add.short")}</span>
        </Button>
      </Show>

      <Show when={sectionProps.status === "idle" || sectionProps.status === "loading"}>
        <p class="rows__empty" role="status">
          {t("common.loading")}
        </p>
      </Show>
      <Show when={sectionProps.status === "error"}>
        <Banner
          tone="error"
          retryLabel={t("common.retry")}
          retryDisabled={sectionProps.busy}
          onRetry={() => void sectionProps.onRefresh()}
        >
          {t("settings.read.error")}
        </Banner>
      </Show>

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
                <p class="row__meta computer-setup__space">
                  {t("settings.computers.setup.space", { space: space() })}
                </p>
              )}
            </Show>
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

      <Show
        when={sectionProps.status === "ready" && managed().length === 0 && !showThisComputerSetup()}
      >
        <EmptyState
          class="computers-empty"
          title={t("settings.computers.empty.title")}
          description={t("settings.computers.empty.body")}
          size="sm"
          align="start"
        />
      </Show>

      <Show when={managed().length > 0}>
        <div class="computers-list">
          <For each={managed()}>
            {(computer) => (
              <button
                class="computers-row"
                type="button"
                data-computer={computer.id}
                aria-label={t("settings.computers.row.open", {
                  name: displayName(computer),
                  state: listStatusText(computer),
                })}
                ref={(element) => ctx.rowButtons.set(computer.id, element)}
                onClick={() => ctx.openDetail(computer)}
              >
                <span class="computers-row__icon" aria-hidden="true">
                  <Icon name={computer.kind === "ssh" ? "server" : "monitor"} size="lg" />
                </span>
                <span class="computers-row__text">
                  <span class="computers-row__line">
                    <span class="computers-row__name">{displayName(computer)}</span>
                    <Show when={isThisComputer(computer)}>
                      <Badge>{t("settings.computers.thisComputer")}</Badge>
                    </Show>
                  </span>
                  <span class="computers-row__meta">
                    {kindOf(computer)} · {sharingOf(computer)}
                  </span>
                </span>
                <span class={`computer-state is-${statusTone(computer)}`}>
                  <span class="computer-state__dot" aria-hidden="true" />
                  {listStatusText(computer)}
                </span>
                <Icon name="chevron-right" size="sm" class="computers-row__chevron" />
              </button>
            )}
          </For>
        </div>
        <Show
          when={
            computeSupported() &&
            sectionProps.computersCapability.always_on &&
            managed().some((computer) => computer.kind === "hosted")
          }
        >
          <p class="panel__note">{t("settings.computers.admin.alwaysOn")}</p>
        </Show>
      </Show>
    </>
  );
}
